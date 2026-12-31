//! Google's free times and company directory against a stand-in server.

mod support;

use ferripost_dav::contacts_sync::{
    ContactsSource, DIRECTORY_BOOK, enable_contacts, sync_contacts,
};
use ferripost_dav::google::{GoogleClient, principal_url};
use ferripost_test_harness::TestDb;
use serde_json::{Value, json};
use support::{MockResponse, MockServer};

fn answer(status: u16, body: &Value) -> MockResponse {
    let mut answer = MockResponse::new(status, &body.to_string());
    answer.headers = vec![("content-type".into(), "application/json".into())];
    answer
}

fn client(server: &MockServer) -> GoogleClient {
    GoogleClient::at("token", &server.url("/calendar/v3/"), &server.url("/v1/"))
}

#[test]
fn the_address_of_an_account_is_escaped() {
    assert_eq!(
        principal_url("a/b@example.org"),
        "https://apidata.googleusercontent.com/caldav/v2/a%2Fb%40example%2Eorg/user"
    );
}

#[tokio::test]
async fn free_times_leave_out_who_shares_nothing() {
    let server = MockServer::start(|request, _| {
        assert_eq!(request.path, "/calendar/v3/freeBusy");
        assert_eq!(request.header("authorization"), Some("Bearer token"));
        answer(
            200,
            &json!({"calendars": {
                "Ann@example.org": {"busy": [
                    {"start": "2027-06-25T10:00:00Z", "end": "2027-06-25T11:00:00Z"},
                    {"start": "2027-06-25T13:00:00+02:00", "end": "2027-06-25T14:00:00+02:00"}]},
                "eve@example.org": {"errors": [{"reason": "notFound"}], "busy": []}}}),
        )
    });
    let people = ["ann@example.org", "eve@example.org"].map(str::to_owned);
    let busy = client(&server)
        .free_busy(&people, 0, 1_000)
        .await
        .expect("busy");
    assert_eq!(busy.len(), 1, "no claim about Eve");
    let ann = &busy["ann@example.org"];
    assert_eq!(ann.len(), 1, "both meetings follow each other");
    assert_eq!(ann[0].end_utc - ann[0].start_utc, 2 * 3_600_000);
}

const BOOKS: &str = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/books/</d:href>
<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;

fn db(home: &str) -> TestDb {
    let db = TestDb::open_in_memory().expect("db");
    db.conn
        .execute(
            "INSERT INTO cal_accounts(id, name, server_url, home_url, username, created_at)
             VALUES (1, 'Work', ?1, ?1, 'me@example.org', 0)",
            [home],
        )
        .expect("account");
    enable_contacts(&db.conn, 1, home).expect("contacts");
    db
}

fn names(db: &TestDb) -> Vec<String> {
    db.conn
        .prepare(
            "SELECT c.full_name FROM dav_contacts c JOIN addressbooks b ON b.id = c.addressbook_id
             WHERE b.url = ?1 ORDER BY 1",
        )
        .expect("query")
        .query_map([DIRECTORY_BOOK], |row| row.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("names")
}

fn person(id: &str, name: &str) -> Value {
    json!({"resourceName": id, "etag": name, "names": [{"displayName": name}],
           "emailAddresses": [{"value": format!("{id}@example.org")}]})
}

#[tokio::test]
async fn the_directory_follows_changes_and_starts_over_when_too_old() {
    let server = MockServer::start(|request, _| {
        let path = request.path.as_str();
        if request.method == "PROPFIND" {
            return MockResponse::xml(207, BOOKS);
        }
        if path.contains("syncToken=old") {
            return answer(400, &json!({"error": {"status": "FAILED_PRECONDITION"}}));
        }
        if path.contains("syncToken=s1") {
            let gone = json!({"resourceName": "p1", "metadata": {"deleted": true}});
            return answer(
                200,
                &json!({"people": [gone, person("p3", "Cem")], "nextSyncToken": "old"}),
            );
        }
        if path.contains("pageToken=2") {
            return answer(
                200,
                &json!({"people": [person("p2", "Bob")], "nextSyncToken": "s1"}),
            );
        }
        answer(
            200,
            &json!({"people": [person("p1", "Ann")], "nextPageToken": "2"}),
        )
    });
    let db = db(&server.url("/books/"));
    let google = client(&server);
    let sync = async || {
        sync_contacts(&db.conn, 1, ContactsSource::Google(&google), 5)
            .await
            .expect("sync");
        names(&db)
    };
    assert_eq!(sync().await, ["Ann", "Bob"]);
    assert_eq!(sync().await, ["Bob", "Cem"], "only the changes");
    assert_eq!(sync().await, ["Ann", "Bob"], "everybody again");
}

#[tokio::test]
async fn a_private_account_has_no_directory_and_that_is_no_error() {
    let server = MockServer::start(|request, _| {
        if request.method == "PROPFIND" {
            return MockResponse::xml(207, BOOKS);
        }
        answer(400, &json!({"error": {"status": "FAILED_PRECONDITION"}}))
    });
    let db = db(&server.url("/books/"));
    let google = client(&server);
    sync_contacts(&db.conn, 1, ContactsSource::Google(&google), 5)
        .await
        .expect("quiet");
    let books: i64 = db
        .conn
        .query_row("SELECT count(*) FROM addressbooks", [], |row| row.get(0))
        .expect("count");
    assert_eq!(books, 0);
}
