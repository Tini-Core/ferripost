//! Finding services, address books and the free time of others, against a
//! loopback server.

mod support;

use std::sync::{Arc, Mutex};

use ferripost_dav::contacts_sync::{
    ContactsSource, disable_contacts, enable_contacts, find_address_books, sync_contacts,
};
use ferripost_dav::dav::{DavError, DavService, SignIn, find_service};
use ferripost_dav::itip::{FreeBusyRequestOptions, ask_free_busy};
use ferripost_test_harness::TestDb;
use support::{MockResponse, MockServer, RecordedRequest};

const SIGN_IN: SignIn<'_> = SignIn::Password {
    username: "ann",
    password: "synthetic",
};

/// Path, version and text of a card.
type Card = (&'static str, &'static str, &'static str);

fn multistatus(responses: &[(&str, String)]) -> MockResponse {
    let responses: String = responses
        .iter()
        .map(|(href, props)| {
            format!(
                "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop>\
                 <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
            )
        })
        .collect();
    let body = format!(
        "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" \
         xmlns:card=\"urn:ietf:params:xml:ns:carddav\" \
         xmlns:cs=\"http://calendarserver.org/ns/\">{responses}</d:multistatus>"
    );
    MockResponse::xml(207, &body)
}

/// Knows one user, whose principal is only reachable over `.well-known`.
fn answer(request: &RecordedRequest, cards: &[Card]) -> MockResponse {
    let link = |name: &str, to: &str| format!("<{name}><d:href>{to}</d:href></{name}>");
    match (request.method.as_str(), request.path.as_str()) {
        ("PROPFIND", "/.well-known/carddav" | "/.well-known/caldav") => {
            MockResponse::new(301, "").header("location", "/dav/")
        }
        ("PROPFIND", "/dav/") => {
            multistatus(&[("/dav/", link("d:current-user-principal", "/dav/ann/"))])
        }
        ("PROPFIND", "/dav/ann/") => multistatus(&[(
            "/dav/ann/",
            link("card:addressbook-home-set", "/dav/books/")
                + &link("c:calendar-home-set", "/dav/calendars/")
                + &link("c:schedule-outbox-URL", "/dav/outbox/"),
        )]),
        ("PROPFIND", "/dav/books/") => multistatus(&[(
            "/dav/books/people/",
            format!(
                "<d:resourcetype><d:collection/><card:addressbook/></d:resourcetype>\
                 <d:displayname>People</d:displayname><cs:getctag>{cards:?}</cs:getctag>"
            ),
        )]),
        ("PROPFIND", "/dav/books/people/") => {
            let etag = |card: &Card| (card.0, format!("<d:getetag>{}</d:getetag>", card.1));
            multistatus(&cards.iter().map(etag).collect::<Vec<_>>())
        }
        ("REPORT", "/dav/books/people/") => {
            let asked = cards.iter().filter(|card| request.body.contains(card.0));
            let text = |card: &Card| {
                let props = format!(
                    "<d:getetag>{}</d:getetag><card:address-data>BEGIN:VCARD\nVERSION:3.0\n{}\n\
                     END:VCARD</card:address-data>",
                    card.1, card.2
                );
                (card.0, props)
            };
            multistatus(&asked.map(text).collect::<Vec<_>>())
        }
        _ => MockResponse::new(404, ""),
    }
}

#[tokio::test]
async fn a_calendar_home_is_found_behind_well_known() {
    let server = MockServer::start(|request, _| answer(request, &[]));
    let found = find_service(
        DavService::Calendars,
        &server.url("/"),
        None,
        SIGN_IN,
        async |location, _| Ok(Some(location)),
    )
    .await
    .expect("found");
    assert_eq!(found.principal, Some(server.url("/dav/ann/")));
    assert_eq!(found.home, server.url("/dav/calendars/"));
    assert_eq!(found.schedule_outbox, Some(server.url("/dav/outbox/")));
}

#[tokio::test]
async fn a_refused_password_ends_the_search() {
    let server = MockServer::start(|_, _| MockResponse::new(401, ""));
    let result = find_address_books(&server.url("/"), None, SIGN_IN).await;
    assert!(matches!(result, Err(DavError::Auth)));
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn contacts_follow_the_server() {
    let cards: Arc<Mutex<Vec<Card>>> = Arc::new(Mutex::new(vec![
        (
            "/dav/books/people/a.vcf",
            "1",
            "FN:Ada\nEMAIL:ada@example.com",
        ),
        (
            "/dav/books/people/b.vcf",
            "1",
            "FN:Bob\nEMAIL:bob@example.com",
        ),
    ]));
    let on_server = Arc::clone(&cards);
    let server =
        MockServer::start(move |request, _| answer(request, &on_server.lock().expect("cards")));
    let db = TestDb::open_in_memory().expect("db");
    db.conn
        .execute(
            "INSERT INTO cal_accounts(id, name, server_url, home_url, username, created_at)
             VALUES (1, 'Ann', ?1, ?1, 'ann', 0)",
            [server.url("/")],
        )
        .expect("account");
    let people = || {
        let found = ferripost_db::repos::suggest_contacts(&db.conn, "example", 10).expect("people");
        let person = |contact: ferripost_db::repos::ContactSuggestion| {
            format!("{} {}", contact.name.unwrap_or_default(), contact.addr)
        };
        found.into_iter().map(person).collect::<Vec<_>>()
    };

    let found = find_address_books(&server.url("/"), None, SIGN_IN)
        .await
        .expect("address books");
    enable_contacts(&db.conn, 1, &found.home).expect("enable");
    sync_contacts(&db.conn, 1, ContactsSource::CardDav(SIGN_IN), 1)
        .await
        .expect("sync");
    assert_eq!(people(), ["Ada ada@example.com", "Bob bob@example.com"]);

    // Nothing changed: one look at the list is enough.
    let before = server.requests().len();
    sync_contacts(&db.conn, 1, ContactsSource::CardDav(SIGN_IN), 2)
        .await
        .expect("sync");
    assert_eq!(server.requests().len(), before + 1);

    // One card changed, one is gone, one is new.
    *cards.lock().expect("cards") = vec![
        (
            "/dav/books/people/a.vcf",
            "2",
            "FN:Ada L\nEMAIL:ada@example.com",
        ),
        (
            "/dav/books/people/c.vcf",
            "1",
            "FN:Cy\nEMAIL:cy@example.com",
        ),
    ];
    sync_contacts(&db.conn, 1, ContactsSource::CardDav(SIGN_IN), 3)
        .await
        .expect("sync");
    assert_eq!(people(), ["Ada L ada@example.com", "Cy cy@example.com"]);

    disable_contacts(&db.conn, 1).expect("disable");
    assert!(people().is_empty());
}

#[tokio::test]
async fn guests_without_information_are_left_out() {
    let server = MockServer::start(|_, _| {
        MockResponse::xml(
            200,
            "<c:schedule-response xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\">\
             <c:response><c:recipient><d:href>mailto:Bob@example.com</d:href></c:recipient>\
             <c:request-status>2.0;Success</c:request-status><c:calendar-data>BEGIN:VCALENDAR\n\
             VERSION:2.0\nBEGIN:VFREEBUSY\nFREEBUSY:19700101T010000Z/PT1H\nEND:VFREEBUSY\n\
             END:VCALENDAR</c:calendar-data></c:response>\
             <c:response><c:recipient><d:href>mailto:cy@example.com</d:href></c:recipient>\
             <c:request-status>3.7;Invalid calendar user</c:request-status></c:response>\
             </c:schedule-response>",
        )
    });
    let request = FreeBusyRequestOptions {
        organizer: "ann@example.com".into(),
        attendees: vec!["bob@example.com".into(), "cy@example.com".into()],
        range_start: 0,
        range_end: 86_400_000,
        uid: "ask-1".into(),
        now_ms: 0,
    };
    let outbox = server.url("/outbox/");
    let client = SIGN_IN.client(&outbox).expect("client");
    let busy = ask_free_busy(&client, &outbox, &request)
        .await
        .expect("answer");
    assert_eq!(busy.len(), 1);
    let bob = &busy["bob@example.com"];
    assert_eq!((bob[0].start_utc, bob[0].end_utc), (3_600_000, 7_200_000));

    let asked = &server.requests()[0];
    assert_eq!(asked.method, "POST");
    assert_eq!(asked.header("originator"), Some("mailto:ann@example.com"));
    assert_eq!(
        asked.header("recipient"),
        Some("mailto:bob@example.com, mailto:cy@example.com")
    );
    assert!(asked.body.contains("METHOD:REQUEST"));
}
