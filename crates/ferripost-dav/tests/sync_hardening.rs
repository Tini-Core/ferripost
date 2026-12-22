//! Review 3 backend hardening regression tests for `ferripost-dav`:
//! - P0-2: partial 207 calendar-list responses (403 member) never delete local calendars
//! - P1-9: permanently failed local creates do not poison `to_fetch` / `fully_complete`
//! - P1-9: incomplete multiget never advances `ctag` on ctag-only calendars
//! - P1-9: invalid/authority-changing `object_url` hrefs are rejected cleanly
//! - P2 #17: multibyte UTF-8 error strings >500 bytes never panic on truncation

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferripost_dav::calendar::push::{PushOutcome, push_op};
use ferripost_dav::calendar::repo;
use ferripost_dav::calendar::sync::{
    DavCalendarInfo, list_calendars, object_url, refresh_calendar_list, sync_account, sync_calendar,
};
use ferripost_dav::dav::client::{DavClientOptions, DavCredentials, DavHttpClient};
use ferripost_dav::dav::url::ApprovedOrigin;
use ferripost_test_harness::TestDb;
use rusqlite::params;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SAMPLE_ICS: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:evt-hard@example.invalid\r\nDTSTART:20270601T100000Z\r\nDTEND:20270601T110000Z\r\nSUMMARY:Hardened\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

struct ScriptedResponse {
    status: u16,
    content_type: &'static str,
    body: String,
}

async fn spawn_dav_server(
    handler: impl Fn(&str, &str, &str) -> ScriptedResponse + Send + Sync + 'static,
) -> (
    String,
    Arc<Mutex<Vec<(String, String)>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let log = Arc::new(Mutex::new(Vec::new()));
    let log_clone = Arc::clone(&log);
    let handler = Arc::new(handler);

    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let log = Arc::clone(&log_clone);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && buf.len() >= end + content_len
                    {
                        break;
                    }
                }
                let end = header_end.unwrap_or(buf.len());
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let body = String::from_utf8_lossy(&buf[end..]).into_owned();
                let first = head.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET").to_owned();
                let path = parts.next().unwrap_or("/").to_owned();
                log.lock()
                    .expect("log")
                    .push((method.clone(), path.clone()));

                let resp = handler(&method, &path, &body);
                let reason = match resp.status {
                    200 => "OK",
                    207 => "Multi-Status",
                    403 => "Forbidden",
                    404 => "Not Found",
                    _ => "Status",
                };
                let raw = format!(
                    "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.status,
                    resp.content_type,
                    resp.body.len(),
                    resp.body
                );
                let _ = sock.write_all(raw.as_bytes()).await;
                let _ = sock.flush().await;
            });
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), log, task)
}

fn loopback_client(base: &str) -> DavHttpClient {
    let origin = ApprovedOrigin::parse(base).expect("approved origin");
    DavHttpClient::new(DavClientOptions {
        credentials: DavCredentials::new("alice".into(), "secret".into()),
        approved_origin: origin,
        timeout: Duration::from_secs(5),
        max_response_bytes: 1024 * 1024,
        max_redirects: 2,
        follow_cross_origin: false,
        user_agent: "FerripostTest/1.0".into(),
    })
    .expect("dav client")
}

fn seed_account(db: &TestDb, base: &str) -> repo::CalAccountRow {
    let server_url = format!("{base}/");
    let home_url = format!("{base}/home/");
    let id: i64 = db
        .conn
        .query_row(
            "INSERT INTO cal_accounts (name, server_url, home_url, username, created_at)
             VALUES ('test', ?1, ?2, 'alice', 0) RETURNING id",
            params![server_url, home_url],
            |r| r.get(0),
        )
        .expect("seed account");
    repo::CalAccountRow {
        id,
        name: "test".to_owned(),
        server_url,
        principal_url: None,
        home_url,
        username: "alice".to_owned(),
        schedule_inbox_url: None,
        schedule_outbox_url: None,
        user_addresses: "[]".to_owned(),
        auto_schedule: false,
        itip_sender: None,
        mail_account_id: None,
        state: "ok".to_owned(),
        last_error: None,
        last_sync: None,
    }
}

fn seed_calendar(db: &TestDb, account_id: i64, url: &str, name: &str) -> repo::CalendarRow {
    let id: i64 = db
        .conn
        .query_row(
            "INSERT INTO calendars (account_id, url, display_name, components, supports_sync)
             VALUES (?1, ?2, ?3, 'VEVENT,VTODO', 0) RETURNING id",
            params![account_id, url, name],
            |r| r.get(0),
        )
        .expect("seed calendar");
    repo::get_calendar(&db.conn, id)
        .expect("get calendar")
        .expect("exists")
}

#[tokio::test]
async fn p0_2_partial_207_calendar_list_with_403_never_deletes_local_calendars() {
    let (base, _log, server) = spawn_dav_server(|method, path, _body| {
        if method == "PROPFIND" && path == "/home/" {
            let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/">
  <d:response>
    <d:href>/home/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/home/work/</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
        <d:displayname>Work</d:displayname>
        <cs:getctag>ctag-work-1</cs:getctag>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/home/personal/</d:href>
    <d:status>HTTP/1.1 403 Forbidden</d:status>
  </d:response>
</d:multistatus>"#;
            return ScriptedResponse {
                status: 207,
                content_type: "application/xml; charset=utf-8",
                body: xml.to_owned(),
            };
        }
        ScriptedResponse {
            status: 207,
            content_type: "application/xml; charset=utf-8",
            body: r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"/>"#.to_owned(),
        }
    })
    .await;

    let db = TestDb::open_in_memory().expect("db");
    let account = seed_account(&db, &base);
    let _work = seed_calendar(&db, account.id, &format!("{base}/home/work/"), "Work");
    let personal = seed_calendar(
        &db,
        account.id,
        &format!("{base}/home/personal/"),
        "Personal",
    );
    let client = loopback_client(&base);

    let outcome = list_calendars(&client, &account.home_url)
        .await
        .expect("list_calendars");
    assert_eq!(outcome.calendars().len(), 1);
    assert_eq!(outcome.failed_or_skipped(), 1);
    assert!(
        !outcome.is_complete(),
        "a 403 calendar inside a 207 response MUST mark the list incomplete"
    );

    refresh_calendar_list(&db.conn, &account, &outcome).expect("refresh");
    assert!(
        repo::get_calendar(&db.conn, personal.id)
            .expect("query")
            .is_some(),
        "existing local calendar must NOT be deleted on partial 207 list"
    );

    // Also prove sync_account itself preserves the local calendar end-to-end.
    sync_account(&db.conn, &client, &account, false, 1000)
        .await
        .expect("sync_account");
    assert!(
        repo::get_calendar(&db.conn, personal.id)
            .expect("query")
            .is_some(),
        "sync_account must preserve local calendars when 207 list has a 403 entry"
    );

    server.abort();
}

#[tokio::test]
async fn p1_9_dead_create_does_not_poison_sync_completeness_and_survives() {
    let (base, log, server) = spawn_dav_server(|method, path, _body| match (method, path) {
        ("PUT", p) if p.contains("local-only") => ScriptedResponse {
            status: 403,
            content_type: "text/plain",
            body: "forbidden".to_owned(),
        },
        ("REPORT", "/home/work/") => {
            // Empty server snapshot: remote event "remote-gone.ics" was deleted on server.
            ScriptedResponse {
                status: 207,
                content_type: "application/xml; charset=utf-8",
                body: r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"/>"#
                    .to_owned(),
            }
        }
        _ => ScriptedResponse {
            status: 404,
            content_type: "text/plain",
            body: "not found".to_owned(),
        },
    })
    .await;

    let db = TestDb::open_in_memory().expect("db");
    let account = seed_account(&db, &base);
    let cal = seed_calendar(&db, account.id, &format!("{base}/home/work/"), "Work");

    // Existing synced object that has since been deleted on the server.
    repo::upsert_object(
        &db.conn,
        &repo::UpsertObjectInput {
            calendar_id: cal.id,
            href: "/home/work/remote-gone.ics",
            etag: Some("\"e-old\""),
            ics: SAMPLE_ICS,
            pending_op: None,
        },
    )
    .expect("seed remote obj");

    // Local create whose PUT will permanently fail with HTTP 403.
    let local_obj_id = repo::enqueue_create(
        &db.conn,
        &cal,
        "local-only@example.invalid",
        SAMPLE_ICS,
        1000,
    )
    .expect("enqueue create");
    let op = repo::list_pending_ops(&db.conn, account.id, 1000)
        .expect("ops")
        .into_iter()
        .next()
        .expect("one op");

    let client = loopback_client(&base);
    let outcome = push_op(&db.conn, &client, &account, &op, &cal, 1000)
        .await
        .expect("push_op");
    assert!(matches!(outcome, PushOutcome::Dead { .. }));

    // Re-sync the calendar: must NOT multiget the failed local create, MUST
    // prove completeness so `remote-gone.ics` is deleted and ctag advances,
    // while preserving the local create's object row!
    let info = DavCalendarInfo {
        url: cal.url.clone(),
        display_name: Some("Work".into()),
        color: None,
        components: vec!["VEVENT".into()],
        ctag: Some("ctag-after-dead-create".into()),
        sync_token: None,
        read_only: false,
        supports_sync_collection: false,
        description: None,
        order: None,
    };
    let cal_fresh = repo::get_calendar(&db.conn, cal.id)
        .expect("cal")
        .expect("exists");
    let changed = sync_calendar(&db.conn, &client, &cal_fresh, &info, true, 1_000)
        .await
        .expect("sync_calendar");
    assert!(changed, "remote-gone.ics should be reconciled");

    // Verify `remote-gone.ics` was deleted (proving `fully_complete` was true!).
    let remote_gone_count: i64 = db
        .conn
        .query_row(
            "SELECT COUNT(*) FROM cal_objects WHERE href = '/home/work/remote-gone.ics'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(remote_gone_count, 0, "deleted remote object must be pruned");

    // Verify the failed local create was preserved locally.
    assert!(
        repo::get_object(&db.conn, local_obj_id)
            .expect("get local")
            .is_some(),
        "failed local create must remain preserved locally"
    );

    // Verify ctag advanced cleanly.
    let updated_cal = repo::get_calendar(&db.conn, cal.id)
        .expect("cal")
        .expect("exists");
    assert_eq!(
        updated_cal.ctag.as_deref(),
        Some("ctag-after-dead-create"),
        "ctag must advance because failed create did not poison completeness"
    );

    // Verify only 1 REPORT was sent (no multiget for the failed local create).
    let requests = log.lock().expect("log");
    assert_eq!(
        requests.iter().filter(|(m, _)| m == "REPORT").count(),
        1,
        "must not issue a calendar-multiget for a failed local create"
    );

    server.abort();
}

#[tokio::test]
async fn p1_9_incomplete_multiget_does_not_advance_ctag_on_ctag_only_calendar() {
    let (base, _log, server) = spawn_dav_server(|method, path, body| {
        if method == "REPORT" && path == "/home/work/" && body.contains("calendar-query") {
            let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/home/work/a.ics</d:href>
    <d:propstat>
      <d:prop><d:getetag>"e1"</d:getetag></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/home/work/b.ics</d:href>
    <d:propstat>
      <d:prop><d:getetag>"e2"</d:getetag></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
            return ScriptedResponse {
                status: 207,
                content_type: "application/xml; charset=utf-8",
                body: xml.to_owned(),
            };
        }
        if method == "REPORT" && path == "/home/work/" && body.contains("calendar-multiget") {
            // Return ONLY a.ics, omitting b.ics → partial multiget!
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/home/work/a.ics</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"e1"</d:getetag>
        <c:calendar-data>{SAMPLE_ICS}</c:calendar-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
            );
            return ScriptedResponse {
                status: 207,
                content_type: "application/xml; charset=utf-8",
                body: xml,
            };
        }
        ScriptedResponse {
            status: 404,
            content_type: "text/plain",
            body: "not found".to_owned(),
        }
    })
    .await;

    let db = TestDb::open_in_memory().expect("db");
    let account = seed_account(&db, &base);
    let cal = seed_calendar(&db, account.id, &format!("{base}/home/work/"), "Work");
    repo::update_calendar_state(&db.conn, cal.id, Some("ctag-old"), None).expect("set old ctag");
    let cal = repo::get_calendar(&db.conn, cal.id)
        .expect("cal")
        .expect("exists");

    let info = DavCalendarInfo {
        url: cal.url.clone(),
        display_name: Some("Work".into()),
        color: None,
        components: vec!["VEVENT".into()],
        ctag: Some("ctag-new".into()),
        sync_token: None,
        read_only: false,
        supports_sync_collection: false,
        description: None,
        order: None,
    };
    let client = loopback_client(&base);
    let changed = sync_calendar(&db.conn, &client, &cal, &info, false, 1_000)
        .await
        .expect("sync");
    assert!(changed, "a.ics was persisted");

    let after = repo::get_calendar(&db.conn, cal.id)
        .expect("cal")
        .expect("exists");
    assert_eq!(
        after.ctag.as_deref(),
        Some("ctag-old"),
        "partial multiget MUST NOT advance ctag on a ctag-only calendar"
    );

    server.abort();
}

#[test]
fn p1_9_object_url_rejects_invalid_and_authority_changing_hrefs() {
    let db = TestDb::open_in_memory().expect("db");
    let account = seed_account(&db, "https://cal.example.invalid");
    let cal = seed_calendar(
        &db,
        account.id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );

    assert_eq!(
        object_url(&cal, "/home/work/evt.ics").expect("valid href"),
        "https://cal.example.invalid/home/work/evt.ics"
    );
    assert!(
        object_url(&cal, "//evil.example/steal.ics").is_err(),
        "protocol-relative authority change must be rejected"
    );
    assert!(
        object_url(&cal, "https://evil.example/steal.ics").is_err(),
        "absolute foreign URL href must be rejected"
    );
    assert!(
        object_url(&cal, "relative-no-slash.ics").is_err(),
        "relative non-path href must be rejected"
    );
}

#[test]
fn p2_17_multibyte_error_truncation_never_panics() {
    let db = TestDb::open_in_memory().expect("db");
    let account = seed_account(&db, "https://cal.example.invalid");
    let cal = seed_calendar(
        &db,
        account.id,
        "https://cal.example.invalid/home/work/",
        "Work",
    );
    let obj_id = repo::enqueue_create(&db.conn, &cal, "mb-1@example.invalid", SAMPLE_ICS, 1000)
        .expect("enqueue");
    let op_id: i64 = db
        .conn
        .query_row(
            "SELECT id FROM cal_pending_ops WHERE object_id = ?1",
            [obj_id],
            |r| r.get(0),
        )
        .expect("op id");

    // 499 ASCII bytes + multi-byte emoji ('🔥' = 4 bytes) straddles byte 500!
    let mut err = "a".repeat(499);
    err.push_str("🔥🔥🔥 fehler");

    repo::increment_op_attempts(&db.conn, op_id, 1, &err).expect("increment_op_attempts");
    repo::mark_op_dead(&db.conn, op_id, "forbidden", &err, Some(SAMPLE_ICS)).expect("mark_op_dead");

    let stored: String = db
        .conn
        .query_row(
            "SELECT last_error FROM cal_pending_ops WHERE id = ?1",
            [op_id],
            |r| r.get(0),
        )
        .expect("stored error");
    assert!(stored.len() <= 500);
    assert!(stored.starts_with("forbidden: "));
}

#[tokio::test]
async fn complete_calendar_list_preserves_unsynced_edits_and_is_bound_to_home() {
    let (base, _, server) = spawn_dav_server(|_, _, _| ScriptedResponse {
        status: 207,
        content_type: "application/xml",
        body: r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
        <d:response><d:href>/home/work/</d:href><d:propstat><d:prop>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype></d:prop>
        <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
            .to_owned(),
    })
    .await;
    let db = TestDb::open_in_memory().expect("db");
    let mut account = seed_account(&db, &base);
    let local = seed_calendar(&db, account.id, &format!("{base}/home/local/"), "Local");
    let gone = seed_calendar(&db, account.id, &format!("{base}/home/gone/"), "Gone");
    repo::upsert_object(
        &db.conn,
        &repo::UpsertObjectInput {
            calendar_id: local.id,
            href: "/home/local/new.ics",
            etag: None,
            ics: SAMPLE_ICS,
            pending_op: Some("create"),
        },
    )
    .expect("object");
    let outcome = list_calendars(&loopback_client(&base), &account.home_url)
        .await
        .expect("list");
    assert!(outcome.is_complete());
    refresh_calendar_list(&db.conn, &account, &outcome).expect("refresh");
    assert!(
        repo::get_calendar(&db.conn, local.id)
            .expect("get")
            .is_some()
    );
    assert!(
        repo::get_calendar(&db.conn, gone.id)
            .expect("get")
            .is_none()
    );
    account.home_url = format!("{base}/another/");
    assert!(refresh_calendar_list(&db.conn, &account, &outcome).is_err());
    server.abort();
}

/// The settings show how the last sync of an account ended.
#[tokio::test]
async fn a_sync_records_the_state_of_the_account() {
    let status = Arc::new(Mutex::new(401));
    let answer = Arc::clone(&status);
    let (base, _log, server) = spawn_dav_server(move |_, _, _| ScriptedResponse {
        status: *answer.lock().expect("status"),
        content_type: "application/xml; charset=utf-8",
        body: r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"/>"#.to_owned(),
    })
    .await;
    let db = TestDb::open_in_memory().expect("db");
    let account = seed_account(&db, &base);
    let client = loopback_client(&base);
    let state = || {
        let sql = "SELECT state, last_error IS NOT NULL FROM cal_accounts WHERE id = ?1";
        db.conn
            .query_row(sql, [account.id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            })
            .expect("state")
    };

    for (code, expected) in [
        (401, ("needs-reauth", true)),
        (500, ("error", true)),
        (207, ("idle", false)),
    ] {
        *status.lock().expect("status") = code;
        let result = sync_account(&db.conn, &client, &account, false, 1000).await;
        assert_eq!(result.is_ok(), code == 207);
        assert_eq!(state(), (expected.0.to_owned(), expected.1), "HTTP {code}");
    }
    server.abort();
}
