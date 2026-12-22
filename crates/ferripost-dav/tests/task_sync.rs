//! Tasks and a calendar's to-dos against a small CalDAV server that keeps what
//! is uploaded. The rule under test: whatever happens, no edit is lost.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ferripost_dav::calendar::repo::{self, CalAccountRow};
use ferripost_dav::calendar::sync::sync_account;
use ferripost_dav::dav::client::{DavClientOptions, DavCredentials, DavHttpClient};
use ferripost_dav::dav::url::ApprovedOrigin;
use ferripost_dav::vtodo::{self, ReconcileResult, TaskFields, TaskSync, build_todo_ics};
use ferripost_test_harness::TestDb;
use rusqlite::params;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const LIST: &str = "/home/tasks/";

#[derive(Default)]
struct Stored {
    /// Path, then ETag number and content.
    files: BTreeMap<String, (u32, String)>,
    changes: u32,
    /// Refuses every upload.
    read_only: bool,
}

impl Stored {
    fn put(&mut self, path: &str, ics: &str) -> u32 {
        self.changes += 1;
        self.files
            .insert(path.to_owned(), (self.changes, ics.to_owned()));
        self.changes
    }

    fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self
            .files
            .values()
            .map(|(_, ics)| vtodo::read_todo(ics).expect("todo").title)
            .collect();
        titles.sort();
        titles
    }

    /// Answers a request with status, extra headers and body.
    fn answer(
        &mut self,
        method: &str,
        path: &str,
        head: &str,
        body: &str,
    ) -> (u16, String, String) {
        let quoted = |tag: u32| format!("\"{tag}\"");
        let header = |name: &str| {
            head.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
        };
        match method {
            "PROPFIND" => {
                let list = format!(
                    "<d:response><d:href>{LIST}</d:href><d:propstat><d:prop>
                     <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
                     <d:displayname>Tasks</d:displayname>
                     <c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set>
                     <cs:getctag>{}</cs:getctag></d:prop>
                     <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                    self.changes
                );
                (207, String::new(), multistatus(&list))
            }
            "REPORT" => {
                let with_data = body.contains("calendar-multiget");
                let mut rows = String::new();
                for (href, (tag, ics)) in &self.files {
                    if with_data && !body.contains(href.as_str()) {
                        continue;
                    }
                    let data = if with_data {
                        format!("<c:calendar-data>{ics}</c:calendar-data>")
                    } else {
                        String::new()
                    };
                    rows += &format!(
                        "<d:response><d:href>{href}</d:href><d:propstat><d:prop>
                         <d:getetag>{}</d:getetag>{data}</d:prop>
                         <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                        quoted(*tag)
                    );
                }
                (207, String::new(), multistatus(&rows))
            }
            "GET" => match self.files.get(path) {
                Some((tag, ics)) => (200, format!("ETag: {}\r\n", quoted(*tag)), ics.clone()),
                None => (404, String::new(), String::new()),
            },
            "PUT" if self.read_only => (403, String::new(), String::new()),
            "PUT" | "DELETE" => {
                let present = self.files.get(path).map(|(tag, _)| quoted(*tag));
                let taken = header("if-none-match").is_some() && present.is_some();
                let outdated = header("if-match").is_some_and(|tag| Some(tag) != present);
                if taken || outdated {
                    return (412, String::new(), String::new());
                }
                if method == "PUT" {
                    let tag = self.put(path, body);
                    return (201, format!("ETag: {}\r\n", quoted(tag)), String::new());
                }
                self.changes += 1;
                self.files.remove(path);
                (204, String::new(), String::new())
            }
            _ => (404, String::new(), String::new()),
        }
    }
}

fn multistatus(rows: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\"
         xmlns:c=\"urn:ietf:params:xml:ns:caldav\"
         xmlns:cs=\"http://calendarserver.org/ns/\">{rows}</d:multistatus>"
    )
}

async fn serve(mut socket: TcpStream, stored: Arc<Mutex<Stored>>) {
    let mut request = Vec::new();
    let mut part = [0_u8; 4096];
    let (head, body) = loop {
        let read = socket.read(&mut part).await.unwrap_or(0);
        if read == 0 {
            return;
        }
        request.extend_from_slice(&part[..read]);
        let text = String::from_utf8_lossy(&request).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let length = head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        });
        if body.len() >= length.unwrap_or(0) {
            break (head.to_owned(), body.to_owned());
        }
    };
    let mut words = head.split_whitespace();
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let (status, headers, body) = stored
        .lock()
        .expect("stored")
        .answer(method, path, &head, &body);
    let answer = format!(
        "HTTP/1.1 {status} Status\r\nContent-Type: application/xml; charset=utf-8\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(answer.as_bytes()).await;
}

struct World {
    db: TestDb,
    client: DavHttpClient,
    account: CalAccountRow,
    stored: Arc<Mutex<Stored>>,
    now: i64,
}

impl World {
    /// A connected account whose only task list is chosen for the tasks.
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        let stored = Arc::new(Mutex::new(Stored::default()));
        tokio::spawn({
            let stored = Arc::clone(&stored);
            async move {
                while let Ok((socket, _)) = listener.accept().await {
                    tokio::spawn(serve(socket, Arc::clone(&stored)));
                }
            }
        });
        let db = TestDb::open_in_memory().expect("db");
        db.conn
            .execute(
                "INSERT INTO cal_accounts (id, name, server_url, home_url, username, created_at)
                 VALUES (1, 'test', ?1, ?2, 'alice', 0)",
                params![format!("{base}/"), format!("{base}/home/")],
            )
            .expect("account");
        db.conn
            .execute(
                "INSERT INTO calendars (id, account_id, url, display_name, components, supports_sync)
                 VALUES (1, 1, ?1, 'Tasks', 'VTODO', 0)",
                [format!("{base}{LIST}")],
            )
            .expect("calendar");
        vtodo::set_tasks_calendar(&db.conn, Some(1)).expect("choice");
        let account = repo::get_cal_account(&db.conn, 1)
            .expect("read")
            .expect("account");
        let client = DavHttpClient::new(DavClientOptions {
            credentials: DavCredentials::new("alice".into(), "synthetic".into()),
            approved_origin: ApprovedOrigin::parse(&base).expect("origin"),
            timeout: Duration::from_secs(5),
            max_response_bytes: 1024 * 1024,
            max_redirects: 0,
            follow_cross_origin: false,
            user_agent: "FerripostTest/1.0".into(),
        })
        .expect("client");
        Self {
            db,
            client,
            account,
            stored,
            now: 1_000_000,
        }
    }

    fn server(&self) -> MutexGuard<'_, Stored> {
        self.stored.lock().expect("stored")
    }

    fn reconcile(&self) -> ReconcileResult {
        vtodo::reconcile_account(&self.db.conn, 1, self.now)
            .expect("reconcile")
            .expect("chosen")
    }

    /// What the app does on each sync. Returns the titles that were kept aside.
    async fn sync(&mut self) -> Vec<String> {
        self.now += 60_000;
        let mut kept = self.reconcile().kept_aside;
        sync_account(&self.db.conn, &self.client, &self.account, false, self.now)
            .await
            .expect("sync");
        kept.extend(self.reconcile().kept_aside);
        kept
    }

    /// Syncs until nothing is left to upload.
    async fn settle(&mut self) {
        for _ in 0..3 {
            assert!(self.sync().await.is_empty());
        }
        let result = self.reconcile();
        assert!(!result.queued && !result.tasks_changed, "{result:?}");
    }

    fn add(&self, title: &str) -> i64 {
        self.db
            .conn
            .query_row(
                "INSERT INTO tasks (source_kind, title, status, created_at)
                 VALUES ('manual', ?1, 'open', 0) RETURNING id",
                [title],
                |r| r.get(0),
            )
            .expect("task")
    }

    fn rename(&self, from: &str, to: &str) {
        let changed = self
            .db
            .conn
            .execute("UPDATE tasks SET title = ?2 WHERE title = ?1", [from, to])
            .expect("rename");
        assert_eq!(changed, 1);
    }

    /// Another device changes the title of the only to-do.
    fn rename_on_server(&self, to: &str) {
        let mut server = self.server();
        let (path, ics) = server
            .files
            .iter()
            .map(|(path, (_, ics))| (path.clone(), ics.clone()))
            .next()
            .expect("one to-do");
        let from = vtodo::read_todo(&ics).expect("todo").title;
        let ics = ics.replace(&format!("SUMMARY:{from}"), &format!("SUMMARY:{to}"));
        server.put(&path, &ics);
    }

    fn titles(&self) -> Vec<String> {
        self.db
            .conn
            .prepare("SELECT title FROM tasks ORDER BY title")
            .expect("query")
            .query_map([], |r| r.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("titles")
    }
}

fn todo(uid: &str, title: &str) -> String {
    let fields = TaskFields {
        title: title.to_owned(),
        notes: None,
        due: None,
        done: false,
    };
    build_todo_ics(uid, &fields, 1000, None)
}

#[tokio::test]
async fn tasks_travel_both_ways() {
    let mut world = World::new().await;
    world.add("From here");
    world
        .server()
        .put("/home/tasks/phone.ics", &todo("phone", "From the phone"));
    world.settle().await;
    let both = ["From here", "From the phone"];
    assert_eq!(world.titles(), both);
    assert_eq!(world.server().titles(), both);

    world.rename("From the phone", "Renamed here");
    world.settle().await;
    assert_eq!(world.server().titles(), ["From here", "Renamed here"]);
    let states = vtodo::task_sync_states(&world.db.conn, world.now).expect("states");
    assert_eq!(states.len(), 2);
    assert!(states.values().all(|state| *state == TaskSync::Synced));

    world.server().files.remove("/home/tasks/phone.ics");
    world.server().changes += 1;
    world.settle().await;
    assert_eq!(world.titles(), ["From here"]);

    world
        .db
        .conn
        .execute("DELETE FROM tasks", [])
        .expect("delete");
    world.settle().await;
    assert!(world.server().files.is_empty());
}

/// The upload meets a newer version on the server (412).
#[tokio::test]
async fn a_task_changed_on_both_sides_keeps_both_versions() {
    let mut world = World::new().await;
    world.add("Plan");
    world.settle().await;
    world.rename("Plan", "Plan, edited here");
    world.rename_on_server("Plan, edited there");

    assert_eq!(world.sync().await, ["Plan, edited here"]);
    world.settle().await;
    let both = ["Plan, edited here", "Plan, edited there"];
    assert_eq!(world.titles(), both);
    assert_eq!(world.server().titles(), both);
}

/// The edit happens while the calendar is being fetched.
#[tokio::test]
async fn an_edit_during_the_sync_is_kept_as_well() {
    let mut world = World::new().await;
    world.add("Plan");
    world.settle().await;
    world.rename_on_server("Plan, edited there");
    sync_account(
        &world.db.conn,
        &world.client,
        &world.account,
        false,
        world.now,
    )
    .await
    .expect("sync");
    world.rename("Plan", "Plan, edited here");
    assert_eq!(world.reconcile().kept_aside, ["Plan, edited here"]);
    world.settle().await;
    assert_eq!(world.server().titles(), world.titles());
    assert_eq!(world.titles().len(), 2);
}

#[tokio::test]
async fn an_edited_task_survives_its_deletion_on_the_server() {
    let mut world = World::new().await;
    world.add("Plan");
    world.settle().await;
    world.rename("Plan", "Plan, edited here");
    {
        let mut server = world.server();
        server.files.clear();
        server.changes += 1;
    }
    world.sync().await;
    world.sync().await;
    assert_eq!(world.titles(), ["Plan, edited here"]);
    // It is offered again a day later.
    world.now += 25 * 3_600_000;
    world.settle().await;
    assert_eq!(world.server().titles(), ["Plan, edited here"]);
}

#[tokio::test]
async fn a_refused_edit_stays_and_is_offered_again_a_day_later() {
    let mut world = World::new().await;
    world.add("Plan");
    world.settle().await;
    world.server().read_only = true;
    world.rename("Plan", "Plan, edited here");
    world.sync().await;
    world.sync().await;
    assert_eq!(world.titles(), ["Plan, edited here"]);
    let refused: i64 = world
        .db
        .conn
        .query_row("SELECT count(*) FROM cal_pending_ops", [], |r| r.get(0))
        .expect("ops");
    assert_eq!(refused, 1, "it is not offered again on every sync");

    world.server().read_only = false;
    world.now += 25 * 3_600_000;
    world.settle().await;
    assert_eq!(world.titles(), ["Plan, edited here"]);
    assert_eq!(world.server().titles(), ["Plan, edited here"]);
}

/// A new installation starts with task 1 again. That is another task than the
/// one the server got from the old installation.
#[tokio::test]
async fn tasks_of_another_installation_are_not_mixed_up() {
    let mut world = World::new().await;
    world.server().put(
        "/home/tasks/ferripost-task-1@ferripost.ics",
        &todo("ferripost-task-1@ferripost", "Old"),
    );
    assert_eq!(world.add("New"), 1);
    world.settle().await;
    assert_eq!(world.titles(), ["New", "Old"]);
    assert_eq!(world.server().titles(), ["New", "Old"]);
}

#[tokio::test]
async fn choosing_the_calendar_again_makes_no_duplicates() {
    let mut world = World::new().await;
    world.add("Plan");
    world.settle().await;
    world
        .db
        .conn
        .execute("DELETE FROM task_caldav", [])
        .expect("forget");
    world.settle().await;
    assert_eq!(world.titles(), ["Plan"]);
    assert_eq!(world.server().titles(), ["Plan"]);

    vtodo::set_tasks_calendar(&world.db.conn, None).expect("off");
    let off = vtodo::reconcile_account(&world.db.conn, 1, world.now).expect("off");
    assert!(off.is_none());
    assert_eq!(world.titles(), ["Plan"]);
}
