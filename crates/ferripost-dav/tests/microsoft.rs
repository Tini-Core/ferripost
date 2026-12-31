//! Outlook calendars against a small stand-in for Microsoft Graph that keeps
//! what is sent. The rules under test: no edit is lost, and nobody is written
//! to unless the user asked for it.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ferripost_dav::calendar::repo::{self, CalAccountRow};
use ferripost_dav::calendar::sync::sync_account;
use ferripost_dav::contacts_sync::{
    COLLEAGUES_BOOK, ContactsSource, enable_contacts, sync_contacts,
};
use ferripost_dav::dav::DavError;
use ferripost_dav::itip::BusyType;
use ferripost_dav::microsoft::{GraphClient, Myself};
use ferripost_test_harness::TestDb;
use serde_json::{Value, json};
use support::{MockResponse, MockServer, RecordedRequest};

const EVENTS: &str = "/v1.0/me/calendars/C1/events";

#[derive(Default)]
struct Graph {
    events: BTreeMap<String, Value>,
    /// Single meetings of the series, which the list leaves out.
    meetings: BTreeMap<String, Value>,
    changes: u32,
    /// Everything that changed something: method, path below the events, body.
    log: Vec<(String, String, Value)>,
    /// Fails the next request that starts like this.
    fail: Option<(String, u16)>,
    busy_batches: u32,
}

type Shared = Arc<Mutex<Graph>>;

fn lock(graph: &Shared) -> MutexGuard<'_, Graph> {
    graph.lock().expect("graph")
}

impl Graph {
    fn stamp(&mut self, event: &mut Value) {
        self.changes += 1;
        event["changeKey"] = json!(format!("k{}", self.changes));
        event["@odata.etag"] = json!(format!("W/\"k{}\"", self.changes));
    }

    fn add(&mut self, id: &str, mut event: Value) {
        event["id"] = json!(id);
        self.stamp(&mut event);
        self.events.insert(id.to_owned(), event);
    }

    fn put_meeting(&mut self, id: &str, mut event: Value) {
        event["id"] = json!(id);
        self.stamp(&mut event);
        self.meetings.insert(id.to_owned(), event);
    }

    fn get(&mut self, path: &str) -> (u16, Value) {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        if path == "/v1.0/me/calendars" {
            let calendar =
                json!({"id": "C1", "name": "Work", "hexColor": "#ff0000", "canEdit": true});
            return (200, json!({"value": [calendar]}));
        }
        let Some(rest) = path.strip_prefix(EVENTS) else {
            return (404, json!({"error": {"code": "ErrorItemNotFound"}}));
        };
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            if query.contains("$filter") {
                let uid = |event: &&Value| {
                    let own = event["singleValueExtendedProperties"][0]["value"].as_str();
                    own.is_some_and(|uid| query.contains(&uid.replace('-', "%2D")))
                };
                let found: Vec<&Value> = self.events.values().filter(uid).collect();
                return (200, json!({"value": found}));
            }
            let mut found: Vec<&Value> = self.events.values().collect();
            let count = found.len();
            if query.contains("$top=1&") {
                let key = |e: &&Value| {
                    let key = e["changeKey"].as_str().unwrap_or("k0");
                    key[1..].parse::<u32>().unwrap_or(0)
                };
                found.sort_by_key(key);
                found.reverse();
                found.truncate(1);
            }
            return (200, json!({"@odata.count": count, "value": found}));
        }
        if let Some(series) = rest.strip_suffix("/instances") {
            let all: Vec<&Value> = self.meetings.values().collect();
            assert!(self.events.contains_key(series));
            return (200, json!({"value": all}));
        }
        match self.events.get(rest).or_else(|| self.meetings.get(rest)) {
            Some(event) => (200, event.clone()),
            None => (404, json!({"error": {"code": "ErrorItemNotFound"}})),
        }
    }

    fn answer(&mut self, request: &RecordedRequest) -> (u16, Value) {
        assert_eq!(request.header("authorization"), Some("Bearer token"));
        assert!(
            request
                .header("prefer")
                .is_some_and(|p| p.contains("ImmutableId"))
        );
        let body: Value = serde_json::from_str(&request.body).unwrap_or(Value::Null);
        if let Some((start, status)) = &self.fail
            && format!("{} {}", request.method, request.path).starts_with(start.as_str())
        {
            let status = *status;
            self.fail = None;
            return (status, json!({"error": {"code": "Broken"}}));
        }
        if request.path == "/v1.0/$batch" {
            let requests = body["requests"].as_array().expect("requests");
            assert!(requests.len() <= 20);
            let slow = self.busy_batches > 0;
            self.busy_batches = self.busy_batches.saturating_sub(1);
            // The answers come in any order.
            let answers: Vec<Value> = requests
                .iter()
                .enumerate()
                .rev()
                .map(|(i, one)| {
                    if slow && i == 0 {
                        return json!({"id": one["id"], "status": 429, "headers": {"Retry-After": "0"}});
                    }
                    let path = format!("/v1.0{}", one["url"].as_str().expect("url"));
                    let (status, body) = self.get(&path);
                    json!({"id": one["id"], "status": status, "body": body})
                })
                .collect();
            return (200, json!({"responses": answers}));
        }
        if request.method == "GET" {
            return self.get(&request.path);
        }
        let rest = request.path.strip_prefix(EVENTS).expect("an event");
        let rest = rest.trim_start_matches('/').to_owned();
        self.log
            .push((request.method.clone(), rest.clone(), body.clone()));
        let (id, action) = rest.split_once('/').unwrap_or((&rest, ""));
        match (request.method.as_str(), action) {
            ("POST", "") => {
                let mut event = body;
                event["iCalUId"] = json!("SERVER-UID");
                event["isOrganizer"] = json!(true);
                event["originalStartTimeZone"] = event["start"]["timeZone"].clone();
                if !event["recurrence"].is_null() {
                    event["type"] = json!("seriesMaster");
                }
                let id = format!("N{}", self.changes);
                self.add(&id, event);
                (201, self.events[&id].clone())
            }
            ("PATCH", _) => {
                let main = self.events.contains_key(id);
                let list = if main { &self.events } else { &self.meetings };
                let Some(mut event) = list.get(id).cloned() else {
                    return (404, Value::Null);
                };
                if request
                    .header("if-match")
                    .is_some_and(|etag| event["@odata.etag"] != etag)
                {
                    return (412, Value::Null);
                }
                for (key, value) in body.as_object().expect("fields") {
                    event[key] = value.clone();
                }
                if main {
                    self.add(id, event.clone());
                } else {
                    self.put_meeting(id, event.clone());
                }
                (200, event)
            }
            ("DELETE", _) => {
                let gone = self.events.remove(id).or_else(|| self.meetings.remove(id));
                self.changes += 1;
                (if gone.is_some() { 204 } else { 404 }, Value::Null)
            }
            ("POST", "decline") => {
                self.events.remove(id);
                self.meetings.remove(id);
                (202, Value::Null)
            }
            ("POST", "accept" | "tentativelyAccept") => {
                let mut event = self.events[id].clone();
                let answer = if action == "accept" {
                    "accepted"
                } else {
                    "tentativelyAccepted"
                };
                event["responseStatus"] = json!({"response": answer});
                self.add(id, event);
                (202, Value::Null)
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    fn calls(&self) -> Vec<String> {
        let call = |(method, path, _): &(String, String, Value)| format!("{method} {path}");
        self.log.iter().map(call).collect()
    }
}

struct Setup {
    db: TestDb,
    graph: Shared,
    client: GraphClient,
    account: CalAccountRow,
    _server: MockServer,
}

fn client_for(server: &MockServer) -> GraphClient {
    let me = Myself {
        address: "me@example.org".into(),
        others: vec!["alias@example.org".into()],
    };
    GraphClient::new("token", &server.url("/v1.0/me/"), me).expect("client")
}

fn json_answer((status, body): (u16, Value)) -> MockResponse {
    let text = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut answer = MockResponse::new(status, &text);
    answer.headers = vec![("content-type".into(), "application/json".into())];
    answer
}

fn setup() -> Setup {
    let graph = Shared::default();
    let kept = Arc::clone(&graph);
    let server = MockServer::start(move |request, _| json_answer(lock(&kept).answer(request)));
    let db = TestDb::open_in_memory().expect("db");
    let home = server.url("/v1.0/me/");
    db.conn
        .execute(
            "INSERT INTO cal_accounts(id, name, server_url, home_url, username, created_at)
             VALUES (1, 'Work', ?1, ?1, 'me@example.org', 0)",
            [&home],
        )
        .expect("account");
    Setup {
        account: repo::get_cal_account(&db.conn, 1)
            .expect("read")
            .expect("account"),
        client: client_for(&server),
        graph,
        db,
        _server: server,
    }
}

impl Setup {
    async fn sync(&self) {
        let now = chrono::Utc::now().timestamp_millis();
        sync_account(&self.db.conn, &self.client, &self.account, false, now)
            .await
            .expect("sync");
    }

    fn ics(&self) -> Vec<String> {
        self.db
            .conn
            .prepare("SELECT ics FROM cal_objects ORDER BY id")
            .expect("query")
            .query_map([], |row| row.get::<_, String>(0))
            .expect("rows")
            .map(|ics| ics.expect("ics").replace("\r\n ", ""))
            .collect()
    }

    fn count(&self, what: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM {what}");
        self.db
            .conn
            .query_row(&sql, [], |row| row.get(0))
            .expect("count")
    }

    fn calendar(&self) -> repo::CalendarRow {
        repo::list_calendars(&self.db.conn, 1)
            .expect("list")
            .remove(0)
    }

    /// The user edits the only event.
    fn edit(&self, change: impl Fn(&str) -> String) {
        let id = self
            .db
            .conn
            .query_row("SELECT id FROM cal_objects", [], |row| row.get(0));
        let object = repo::get_object(&self.db.conn, id.expect("id"))
            .expect("read")
            .expect("object");
        let ics = change(&object.ics);
        assert_ne!(ics, object.ics, "the edit changes something");
        repo::enqueue_update(&self.db.conn, &object, &self.calendar(), &ics, 1).expect("edit");
    }

    fn create(&self, uid: &str, lines: &str) {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n{}\r\nEND:VEVENT\r\n\
             END:VCALENDAR\r\n",
            lines.replace('\n', "\r\n")
        );
        repo::enqueue_create(&self.db.conn, &self.calendar(), uid, &ics, 1).expect("create");
    }
}

fn plain(subject: &str) -> Value {
    json!({
        "type": "singleInstance", "iCalUId": format!("uid-{subject}"), "subject": subject,
        "isOrganizer": true, "originalStartTimeZone": "W. Europe Standard Time",
        "start": {"dateTime": "2099-06-25T10:00:00.0000000", "timeZone": "UTC"},
        "end": {"dateTime": "2099-06-25T11:00:00.0000000", "timeZone": "UTC"},
    })
}

fn invitation() -> Value {
    let mut event = plain("Review");
    event["isOrganizer"] = json!(false);
    event["organizer"] = json!({"emailAddress": {"address": "boss@example.org"}});
    event["responseStatus"] = json!({"response": "notResponded"});
    event["attendees"] =
        json!([{"type": "required", "emailAddress": {"address": "me@example.org"}}]);
    event
}

/// Thursdays at nine in Berlin, from June 25 2099.
fn series() -> Value {
    let mut event = plain("Weekly");
    event["type"] = json!("seriesMaster");
    event["recurrence"] = json!({
        "pattern": {"type": "weekly", "interval": 1, "daysOfWeek": ["thursday"],
                    "firstDayOfWeek": "monday"},
        "range": {"type": "numbered", "startDate": "2099-06-25", "numberOfOccurrences": 4,
                  "recurrenceTimeZone": "W. Europe Standard Time"}});
    event
}

fn meeting(day: &str) -> Value {
    let mut event = plain("Weekly");
    event["type"] = json!("occurrence");
    event["occurrenceId"] = json!(format!("OID.S.{day}"));
    event["start"]["dateTime"] = json!(format!("{day}T10:00:00.0000000"));
    event["end"]["dateTime"] = json!(format!("{day}T11:00:00.0000000"));
    event
}

#[tokio::test]
async fn events_arrive_and_leave_and_quiet_rounds_fetch_nothing() {
    let s = setup();
    for i in 0..45 {
        lock(&s.graph).add(&format!("E{i:02}"), plain(&format!("Event {i:02}")));
    }
    lock(&s.graph).busy_batches = 1;
    s.sync().await;
    assert_eq!(s.count("cal_objects"), 45);
    let calendar = s.calendar();
    assert_eq!(calendar.display_name, "Work");
    assert!(calendar.ctag.is_some());

    let before = s._server.requests().len();
    s.sync().await;
    assert_eq!(
        s._server.requests().len(),
        before + 2,
        "calendars and their state"
    );

    lock(&s.graph).events.remove("E07");
    s.sync().await;
    assert_eq!(s.count("cal_objects"), 44);
    assert!(lock(&s.graph).log.is_empty(), "reading changes nothing");
}

#[tokio::test]
async fn an_edit_sends_only_what_changed() {
    let s = setup();
    lock(&s.graph).add("E1", plain("Lunch"));
    s.sync().await;
    s.edit(|ics| ics.replace("SUMMARY:Lunch", "SUMMARY:Dinner"));
    s.sync().await;
    let graph = lock(&s.graph);
    assert_eq!(graph.log.len(), 1);
    assert_eq!(graph.log[0].2, json!({"subject": "Dinner"}));
    assert_eq!(s.count("cal_pending_ops"), 0);
}

#[tokio::test]
async fn an_edit_on_both_sides_keeps_both_versions() {
    let s = setup();
    lock(&s.graph).add("E1", plain("Lunch"));
    s.sync().await;
    s.edit(|ics| ics.replace("SUMMARY:Lunch", "SUMMARY:Mine"));
    lock(&s.graph).add("E1", plain("Theirs"));
    s.sync().await;
    assert!(
        lock(&s.graph).log.is_empty(),
        "their version is not overwritten"
    );
    assert!(s.ics()[0].contains("SUMMARY:Theirs"));
    let kept: String =
        s.db.conn
            .query_row(
                "SELECT ics FROM cal_pending_ops WHERE last_error LIKE 'conflict%'",
                [],
                |r| r.get(0),
            )
            .expect("my version");
    assert!(kept.contains("SUMMARY:Mine"));
}

#[tokio::test]
async fn a_new_event_is_made_once_even_when_the_answer_gets_lost() {
    let s = setup();
    s.sync().await;
    s.create(
        "mine-1",
        "DTSTART;TZID=Europe/Berlin:20990625T120000\nDTEND;TZID=Europe/Berlin:20990625T130000\n\
         SUMMARY:New",
    );
    // The event is made, then the service breaks down before saying so.
    lock(&s.graph).fail = Some((format!("GET {EVENTS}/N"), 500));
    s.sync().await;
    assert_eq!(s.count("cal_pending_ops"), 1, "tried again later");
    assert_eq!(s.count("cal_objects"), 1, "not shown twice");
    s.sync().await;
    assert_eq!(lock(&s.graph).calls(), ["POST "]);
    assert_eq!(s.count("cal_pending_ops"), 0);
    s.sync().await;
    assert_eq!(s.count("cal_objects"), 1);
    assert!(s.ics()[0].contains("UID:mine-1"));
}

#[tokio::test]
async fn a_meeting_whose_answer_got_lost_invites_once_and_stays_one_event() {
    let s = setup();
    s.sync().await;
    s.create(
        "mine-2",
        "DTSTART:20990625T100000Z\nDTEND:20990625T110000Z\nSUMMARY:Plan\n\
         ORGANIZER:mailto:me@example.org\nATTENDEE:mailto:ann@example.org",
    );
    lock(&s.graph).fail = Some((format!("GET {EVENTS}/N"), 500));
    s.sync().await;
    s.sync().await;
    s.sync().await;
    assert_eq!(lock(&s.graph).calls(), ["POST "]);
    assert_eq!(s.count("cal_objects"), 1);
    assert_eq!(s.count("cal_pending_ops"), 0);
}

#[tokio::test]
async fn only_my_own_meetings_invite_people() {
    for (organizer, invites) in [
        ("me@example.org", true),
        ("alias@example.org", true),
        ("boss@example.org", false),
    ] {
        let s = setup();
        s.sync().await;
        s.create(
            "m-1",
            &format!(
                "DTSTART:20990625T100000Z\nDTEND:20990625T110000Z\nSUMMARY:Plan\n\
                 ORGANIZER:mailto:{organizer}\nATTENDEE:mailto:ann@example.org"
            ),
        );
        s.sync().await;
        let graph = lock(&s.graph);
        assert_eq!(
            graph.log[0].2.get("attendees").is_some(),
            invites,
            "{organizer}"
        );
    }
}

#[tokio::test]
async fn answers_reach_the_organizer_once() {
    let s = setup();
    lock(&s.graph).add("I1", invitation());
    s.sync().await;
    s.edit(|ics| ics.replace("PARTSTAT=NEEDS-ACTION", "PARTSTAT=ACCEPTED"));
    s.sync().await;
    s.sync().await;
    assert_eq!(
        lock(&s.graph).log,
        [(
            "POST".into(),
            "I1/accept".into(),
            json!({"sendResponse": true})
        )]
    );
    assert!(s.ics()[0].contains("PARTSTAT=ACCEPTED"));

    let object = repo::get_object(&s.db.conn, 1)
        .expect("read")
        .expect("object");
    repo::enqueue_delete(&s.db.conn, &object, &s.calendar(), 1).expect("delete");
    s.sync().await;
    assert_eq!(
        lock(&s.graph).calls()[1..],
        ["POST I1/decline", "DELETE I1"]
    );
    assert_eq!(s.count("cal_objects"), 0);
}

#[tokio::test]
async fn single_meetings_of_a_series_are_moved_and_deleted() {
    let s = setup();
    lock(&s.graph).add("S", series());
    for (id, day) in [("M2", "2099-07-02"), ("M3", "2099-07-09")] {
        lock(&s.graph).put_meeting(id, meeting(day));
    }
    s.sync().await;
    s.edit(|ics| {
        ics.replace(
            "END:VEVENT",
            "EXDATE;TZID=Europe/Berlin:20990709T120000\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\n\
             UID:uid-Weekly\r\nRECURRENCE-ID;TZID=Europe/Berlin:20990702T120000\r\n\
             DTSTART;TZID=Europe/Berlin:20990702T150000\r\n\
             DTEND;TZID=Europe/Berlin:20990702T160000\r\nSUMMARY:Weekly\r\nEND:VEVENT",
        )
    });
    s.sync().await;
    let graph = lock(&s.graph);
    assert_eq!(graph.calls(), ["DELETE M3", "PATCH M2"]);
    let moved = &graph.log[1].2;
    assert_eq!(moved["start"]["dateTime"], "2099-07-02T15:00:00");
    assert!(moved.get("subject").is_none() && moved.get("recurrence").is_none());
}

#[tokio::test]
async fn a_change_that_stops_halfway_is_finished_and_is_no_conflict() {
    let s = setup();
    lock(&s.graph).add("S", series());
    lock(&s.graph).put_meeting("M3", meeting("2099-07-09"));
    s.sync().await;
    s.edit(|ics| {
        ics.replace("SUMMARY:Weekly", "SUMMARY:Jour fixe").replace(
            "END:VEVENT",
            "EXDATE;TZID=Europe/Berlin:20990709T120000\r\nEND:VEVENT",
        )
    });
    lock(&s.graph).fail = Some((format!("DELETE {EVENTS}/M3"), 500));
    s.sync().await;
    assert_eq!(s.count("cal_pending_ops WHERE status = 'pending'"), 1);
    s.sync().await;
    assert_eq!(
        s.count("cal_pending_ops"),
        0,
        "no conflict with our own first step"
    );
    assert_eq!(lock(&s.graph).calls(), ["PATCH S", "DELETE M3"]);
}

#[tokio::test]
async fn what_outlook_cannot_do_is_refused_before_anything_changes() {
    let s = setup();
    lock(&s.graph).add("S", series());
    s.sync().await;
    s.edit(|ics| {
        ics.replace("SUMMARY:Weekly", "SUMMARY:Other")
            .replace("END:VEVENT", "RDATE:20990801T100000Z\r\nEND:VEVENT")
    });
    s.sync().await;
    assert!(lock(&s.graph).log.is_empty());
    assert_eq!(
        s.count("cal_pending_ops WHERE last_error LIKE 'forbidden%'"),
        1,
        "the edit is kept"
    );
}

#[tokio::test]
async fn free_times_of_colleagues() {
    let server = MockServer::start(|request, _| {
        assert_eq!(request.path, "/v1.0/me/calendar/getSchedule");
        let time = |at: &str| json!({"dateTime": at, "timeZone": "UTC"});
        json_answer((
            200,
            json!({"value": [
                {"scheduleId": "Ann@example.org", "scheduleItems": [
                    {"status": "oof", "start": time("2027-06-25T10:00:00.0000000"), "end": time("2027-06-25T11:00:00.0000000")},
                    {"status": "free", "start": time("2027-06-25T12:00:00.0000000"), "end": time("2027-06-25T13:00:00.0000000")}]},
                {"scheduleId": "bob@example.org", "availabilityView": "0220", "scheduleItems": []},
                {"scheduleId": "eve@example.org", "error": {"message": "unknown"}},
            ]}),
        ))
    });
    let start = 1_813_917_600_000;
    let people = ["ann@example.org", "bob@example.org", "eve@example.org"].map(str::to_owned);
    let busy = client_for(&server)
        .free_busy(&people, start, start + 86_400_000)
        .await
        .expect("busy");
    assert_eq!(busy.len(), 2, "no claim about Eve");
    assert_eq!(busy["ann@example.org"].len(), 1);
    assert_eq!(
        busy["ann@example.org"][0].busy_type,
        BusyType::BusyUnavailable
    );
    let bob = &busy["bob@example.org"][0];
    assert_eq!(
        (bob.start_utc - start, bob.end_utc - start),
        (900_000, 2_700_000)
    );
}

#[tokio::test]
async fn contacts_and_colleagues_become_address_books() {
    let server = MockServer::start(|request, _| {
        let path = request.path.as_str();
        let body = if path.starts_with("/v1.0/me/contacts?$select=parentFolderId") {
            json!({"value": [{"parentFolderId": "MAIN"}]})
        } else if path.starts_with("/v1.0/me/contactFolders?") {
            json!({"value": [{"id": "MAIN", "displayName": "Contacts"}, {"id": "F2", "displayName": "Customers"}]})
        } else if path.starts_with("/v1.0/me/people") {
            json!({"value": [{"id": "p1", "displayName": "Cem", "department": "Sales",
                "scoredEmailAddresses": [{"address": "cem@example.org"}]}, {"id": "p2", "displayName": "No mail"}]})
        } else if path.contains("$count=true") {
            json!({"@odata.count": 1, "value": [{"id": "c1", "changeKey": "k1"}]})
        } else {
            let name = if path.contains("F2") {
                "Customer"
            } else {
                "Ann"
            };
            json!({"value": [{"id": "c1", "changeKey": "k1", "displayName": name, "mobilePhone": "+49 1",
                "emailAddresses": [{"address": format!("{name}@Example.org")}]}]})
        };
        json_answer((200, body))
    });
    let s = setup();
    enable_contacts(&s.db.conn, 1, &server.url("/v1.0/me/")).expect("on");
    let client = client_for(&server);
    let source = ContactsSource::Microsoft(&client);
    sync_contacts(&s.db.conn, 1, source, 5).await.expect("sync");
    let mut found: Vec<String> = s
        .db
        .conn
        .prepare(
            "SELECT b.display_name || ':' || e.email FROM dav_contact_emails e
             JOIN dav_contacts c ON c.id = e.contact_id JOIN addressbooks b ON b.id = c.addressbook_id",
        )
        .expect("query")
        .query_map([], |row| row.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("contacts");
    found.sort();
    assert_eq!(
        found,
        [
            "Colleagues:cem@example.org",
            "Contacts:ann@example.org",
            "Customers:customer@example.org"
        ]
    );
    let before = server.requests().len();
    sync_contacts(&s.db.conn, 1, source, 6)
        .await
        .expect("again");
    assert_eq!(
        server.requests().len(),
        before + 4,
        "nothing changed, nothing fetched"
    );
    assert_eq!(
        s.count(&format!("addressbooks WHERE url = '{COLLEAGUES_BOOK}'")),
        1
    );
}

#[tokio::test]
async fn an_expired_sign_in_is_said_and_pages_stay_on_the_service() {
    let server = MockServer::start(|_, hit| {
        if hit == 0 {
            json_answer((
                401,
                json!({"error": {"code": "InvalidAuthenticationToken"}}),
            ))
        } else {
            json_answer((
                200,
                json!({"value": [], "@odata.nextLink": "https://evil.example/x"}),
            ))
        }
    });
    let client = client_for(&server);
    use ferripost_dav::calendar::sync::CalendarServer;
    let home = server.url("/v1.0/me/");
    assert!(matches!(client.calendars(&home).await, Err(DavError::Auth)));
    assert!(matches!(
        client.calendars(&home).await,
        Err(DavError::InvalidAnswer)
    ));
    assert_eq!(server.requests().len(), 2);
}
