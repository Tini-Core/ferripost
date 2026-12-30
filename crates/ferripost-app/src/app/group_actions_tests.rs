//! Several mails at once: every action on a group, its undo, and that the
//! group never reaches mail the user does not see.

use std::sync::Arc;

use ferripost_db::DbHandle;
use gpui::{Entity, TestAppContext, VisualTestContext};
use rusqlite::params;
use tempfile::TempDir;

use crate::app::mail_actions::GROUP_UNDO;
use crate::app::wiring_tests::{test_services, test_shell};
use crate::lists::Mbox;
use crate::lists::inbox_list::RowAction;
use crate::shell::Shell;

pub(super) struct App<'a> {
    pub(super) shell: Entity<Shell>,
    pub(super) cx: &'a mut VisualTestContext,
    pub(super) db: Arc<DbHandle>,
    _dir: TempDir,
}

/// Threads `t0` (newest) to `t7` in the inbox, one mail each. The even ones
/// are from the shop, the odd ones from Ann. `t1` and `t2` are read, `t2` has
/// a flag. `s0` is spam.
pub(super) fn app(cx: &mut TestAppContext) -> App<'_> {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    db.write(|tx| {
        tx.execute_batch(
            "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,
                                  imap_port,smtp_host,smtp_port,created_at)
             VALUES(1,'Work','me@example.invalid','imap','password','localhost',993,
                    'localhost',465,0);
             INSERT INTO folders(id,account_id,path,special_use) VALUES
               (1,1,'INBOX','\\Inbox'), (2,1,'Archive','\\Archive'), (3,1,'Trash','\\Trash'),
               (4,1,'Junk','\\Junk'), (5,1,'Sent','\\Sent');
             INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,date)
             VALUES(1,4,1,'s0','Spam','spam@example.invalid',1);",
        )?;
        for i in 0..8_i64 {
            let from = ["news@shop.example", "ann@example.invalid"][(i % 2) as usize];
            tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,
                                      date,seen,flagged)
                 VALUES(1,1,?1,?2,'Subject',?3,?4,?5,?6)",
                params![
                    i + 1,
                    format!("t{i}"),
                    from,
                    1000 - i,
                    i == 1 || i == 2,
                    i == 2
                ],
            )?;
        }
        Ok(())
    })
    .expect("seed");
    cx.update(|cx| cx.bind_keys(crate::app::menus::key_bindings()));
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    App {
        shell,
        cx,
        db,
        _dir: dir,
    }
}

impl App<'_> {
    pub(super) fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    pub(super) fn pick(&mut self, threads: &[&str]) {
        let list = self.shell.read_with(self.cx, |s, _| s.inbox_list.clone());
        list.update(self.cx, |list, cx| {
            list.clear_group(cx);
            for thread in threads {
                list.toggle_in_group(thread, cx);
            }
        });
        self.cx.run_until_parked();
    }

    pub(super) fn picked(&mut self) -> Vec<String> {
        let mut keys = self
            .shell
            .read_with(self.cx, |s, cx| s.inbox_list.read(cx).group.keys());
        keys.sort();
        keys
    }

    pub(super) fn shown(&mut self) -> Vec<String> {
        self.shell.read_with(self.cx, |s, cx| {
            let rows = &s.inbox_list.read(cx).rows;
            rows.iter().map(|row| row.thread_key.clone()).collect()
        })
    }

    pub(super) fn open(&mut self) -> Option<String> {
        self.shell
            .read_with(self.cx, |s, cx| s.inbox_list.read(cx).selected_key.clone())
    }

    pub(super) fn act(&mut self, action: RowAction) {
        self.shell.update(self.cx, |s, cx| {
            let targets = s.inbox_list.read(cx).targets();
            s.act_on_threads(&targets, action, cx);
        });
        self.cx.run_until_parked();
    }

    pub(super) fn wait_for_the_end_of_undo(&mut self) {
        self.cx.executor().advance_clock(GROUP_UNDO);
        self.cx.run_until_parked();
    }

    pub(super) fn toast(&mut self) -> String {
        self.shell.read_with(self.cx, |s, _| {
            let toast = s.toasts.current.as_ref();
            toast.map(|toast| toast.text.clone()).unwrap_or_default()
        })
    }

    /// The stored threads that match an SQL condition.
    pub(super) fn stored(&self, condition: &str) -> Vec<String> {
        self.db
            .read(|conn| {
                let sql = format!(
                    "SELECT thread_key FROM messages WHERE {condition} ORDER BY thread_key"
                );
                let mut stmt = conn.prepare(&sql)?;
                let keys = stmt.query_map([], |row| row.get(0))?;
                Ok(keys.collect::<Result<_, _>>()?)
            })
            .expect("threads")
    }

    pub(super) fn ops(&self) -> Vec<serde_json::Value> {
        self.db
            .read(|conn| {
                let mut stmt = conn.prepare("SELECT payload_json FROM op_queue ORDER BY id")?;
                let ops = stmt.query_map([], |row| row.get::<_, String>(0))?;
                Ok(ops.collect::<Result<Vec<_>, _>>()?)
            })
            .expect("ops")
            .iter()
            .map(|op| serde_json::from_str(op).expect("payload"))
            .collect()
    }
}

const ALL: [&str; 9] = ["s0", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7"];

#[gpui::test]
fn a_group_moves_as_one_and_one_undo_brings_it_back(cx: &mut TestAppContext) {
    let mut app = app(cx);
    for (action, target, text) in [
        (RowAction::File, "\\Archive", "3 archived."),
        (RowAction::Delete, "\\Trash", "3 moved to trash."),
        (RowAction::Spam, "\\Junk", "3 moved to junk."),
    ] {
        app.pick(&["t1", "t3", "t4"]);
        app.act(action);
        assert_eq!(app.shown(), ["t0", "t2", "t5", "t6", "t7"], "{action:?}");
        assert!(app.picked().is_empty());
        assert_eq!(app.toast(), text);
        // Nothing is final yet, so a crash now loses nothing.
        assert_eq!(app.stored("1"), ALL);
        assert!(app.ops().is_empty());

        app.keys("z");
        assert_eq!(app.shown().len(), 8);
        assert_eq!(app.picked(), ["t1", "t3", "t4"], "ready for another try");
        app.wait_for_the_end_of_undo();
        assert_eq!(app.stored("1"), ALL, "taken back for good");
        assert!(app.ops().is_empty(), "the server never hears of {target}");
    }

    app.act(RowAction::File);
    app.wait_for_the_end_of_undo();
    assert_eq!(app.stored("1"), ["s0", "t0", "t2", "t5", "t6", "t7"]);
    let ops = app.ops();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0]["targetSpecialUse"], "\\Archive");
    assert_eq!(ops[0]["uids"], serde_json::json!([2, 4, 5]));
    app.keys("z");
    assert_eq!(
        app.stored("1").len(),
        6,
        "too late, and nothing else breaks"
    );
}

#[gpui::test]
fn undo_restores_exactly_the_marks_that_changed(cx: &mut TestAppContext) {
    let mut app = app(cx);
    let unread = app.stored("seen = 0");
    app.pick(&["t1", "t2", "t3", "t4"]);
    app.keys("u");
    assert_eq!(app.toast(), "4 marked as read.");
    assert_eq!(app.stored("seen = 1"), ["t1", "t2", "t3", "t4"]);
    assert_eq!(app.picked().len(), 4, "the group stays for the next action");
    app.keys("z");
    assert_eq!(app.stored("seen = 0"), unread, "t1 and t2 were read before");

    // One mail without a flag is enough to flag the others too.
    app.keys("s");
    assert_eq!(app.stored("flagged = 1"), ["t1", "t2", "t3", "t4"]);
    app.keys("z");
    assert_eq!(app.stored("flagged = 1"), ["t2"]);
    app.keys("s s");
    assert!(app.stored("flagged = 1").is_empty());
    app.keys("z");
    assert_eq!(app.stored("flagged = 1"), ["t1", "t2", "t3", "t4"]);
}

#[gpui::test]
fn the_open_mail_stays_unread_when_undo_made_it_unread(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.keys("j j j");
    assert_eq!(app.open().as_deref(), Some("t3"));
    app.pick(&["t3", "t4"]);
    app.keys("u z");
    assert!(app.stored("seen = 0").contains(&"t4".to_owned()));
    app.pick(&["t1", "t2", "t3"]);
    app.keys("u");
    assert!(app.stored("seen = 0").contains(&"t3".to_owned()));
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| shell.load_mailbox(cx));
    app.cx.run_until_parked();
    assert!(app.stored("seen = 0").contains(&"t3".to_owned()));
}

#[gpui::test]
fn a_second_action_makes_the_first_one_final(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.pick(&["t0", "t1"]);
    app.act(RowAction::Delete);
    app.pick(&["t3", "t4"]);
    app.act(RowAction::ToggleRead);
    assert_eq!(app.stored("1").len(), 7);
    app.keys("z");
    assert_eq!(app.stored("1").len(), 7, "undo is about the latest action");
    assert!(app.stored("seen = 0").contains(&"t3".to_owned()));
}

#[gpui::test]
fn the_keyboard_picks_ranges_and_senders(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.keys("j shift-j shift-down");
    assert_eq!(app.picked(), ["t1", "t2", "t3"]);
    app.keys("shift-k");
    assert_eq!(app.picked(), ["t1", "t2"]);
    assert_eq!(app.open().as_deref(), Some("t1"));
    app.keys("escape");
    assert!(app.picked().is_empty());

    // Moving on keeps the group, so single mails can be picked.
    app.keys("m j j m");
    assert_eq!(app.picked(), ["t1", "t3"]);
    app.keys("m");
    assert_eq!(app.picked(), ["t1"]);
    app.keys("escape shift-m");
    assert_eq!(app.picked(), ["t1", "t3", "t5", "t7"], "all from Ann");
    app.keys("cmd-a");
    assert_eq!(app.picked().len(), 8);
    app.keys("backspace");
    assert!(app.shown().is_empty());
    app.keys("z");
    assert_eq!(app.shown().len(), 8);
}

#[gpui::test]
fn everything_from_a_sender_includes_mail_further_down(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 39)
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,from_addr,date)
                 SELECT 1, 1, 100 + i, 'new' || i,
                        iif(i = 0, 'News@shop.example', 'bob@example.invalid'), 9000 - i
                 FROM n",
            )?)
        })
        .expect("more mail");
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| {
        shell.mailbox.limit = 40;
        shell
            .inbox_list
            .update(cx, |list, _| list.selected_key = Some("new0".to_owned()));
        shell.load_mailbox(cx);
    });
    app.cx.run_until_parked();
    assert_eq!(app.shown().len(), 40, "none of the older mail is loaded");
    app.keys("shift-m");
    assert_eq!(app.picked(), ["new0", "t0", "t2", "t4", "t6"]);
    app.act(RowAction::Delete);
    // What is hidden makes room for the mail below it.
    let shown = app.shown();
    assert!(shown.len() >= 40);
    assert!(shown.contains(&"t1".to_owned()) && !shown.contains(&"t0".to_owned()));
    app.wait_for_the_end_of_undo();
    assert_eq!(
        app.stored("folder_id = 1 AND thread_key LIKE 't%'"),
        ["t1", "t3", "t5", "t7"]
    );
}

#[gpui::test]
fn a_group_ends_when_the_list_shows_something_else(cx: &mut TestAppContext) {
    let mut app = app(cx);
    let shell = app.shell.clone();
    app.pick(&["t1", "t3"]);
    shell.update(app.cx, |shell, cx| shell.show_mailbox(Mbox::Spam, cx));
    app.cx.run_until_parked();
    assert!(app.picked().is_empty());
    app.pick(&["s0"]);
    app.act(RowAction::NotSpam);
    app.wait_for_the_end_of_undo();
    assert_eq!(app.ops()[0]["targetSpecialUse"], "\\Inbox");

    shell.update(app.cx, |shell, cx| shell.show_mailbox(Mbox::Inbox, cx));
    app.cx.run_until_parked();
    app.pick(&["t1", "t3"]);
    shell.update(app.cx, |shell, cx| shell.show_account(Some(1), cx));
    app.cx.run_until_parked();
    assert!(app.picked().is_empty());

    app.pick(&["t1", "t3"]);
    shell.update(app.cx, |shell, cx| shell.jump_to_thread("t5", cx));
    app.cx.run_until_parked();
    assert!(app.picked().is_empty(), "the open mail came from a search");
}

#[gpui::test]
fn mail_that_left_the_inbox_elsewhere_leaves_the_group(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.pick(&["t1", "t3"]);
    app.db
        .write(|tx| {
            Ok(tx.execute(
                "UPDATE messages SET folder_id = 2, uid = 90 WHERE thread_key = 't1'",
                [],
            )?)
        })
        .expect("archived on the phone");
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| shell.load_mailbox(cx));
    app.cx.run_until_parked();
    assert_eq!(app.picked(), ["t3"]);
    app.act(RowAction::Delete);
    app.wait_for_the_end_of_undo();
    assert_eq!(
        app.stored("folder_id = 2"),
        ["t1"],
        "the archive is untouched"
    );
}

#[gpui::test]
fn the_open_mail_stays_open_while_others_go(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.keys("j");
    app.pick(&["t4", "t5"]);
    app.act(RowAction::File);
    assert_eq!(app.open().as_deref(), Some("t1"));
    // When it goes too, the next mail that stays is shown but not read.
    app.pick(&["t1", "t2", "t6"]);
    app.act(RowAction::File);
    assert_eq!(app.open().as_deref(), Some("t3"));
    assert!(app.stored("seen = 0").contains(&"t3".to_owned()));
}

#[gpui::test]
fn holding_the_archive_key_archives_only_once(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.pick(&["t1", "t3"]);
    let stroke = gpui::Keystroke::parse("e").expect("key");
    for is_held in [false, true, true] {
        app.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: stroke.clone(),
            is_held,
            prefer_character_input: false,
        });
        app.cx.run_until_parked();
    }
    assert_eq!(app.shown().len(), 6);
    app.keys("z");
    assert_eq!(app.shown().len(), 8);
}

#[gpui::test]
fn a_failed_removal_shows_the_mails_again(cx: &mut TestAppContext) {
    let mut app = app(cx);
    app.pick(&["t1", "t3"]);
    app.act(RowAction::Delete);
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON op_queue
                 BEGIN SELECT raise(ABORT, 'disk full'); END",
            )?)
        })
        .expect("trigger");
    app.wait_for_the_end_of_undo();
    assert_eq!(app.stored("1"), ALL);
    assert_eq!(app.shown().len(), 8);
}

/// 600 more mails, `b1000` to `b1599`, which take several parts to remove.
fn delete_600(app: &mut App<'_>) {
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1000 UNION ALL SELECT i + 1 FROM n WHERE i < 1599)
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,from_addr,date)
                 SELECT 1, 1, i, 'b' || i, 'bob@example.invalid', i FROM n",
            )?)
        })
        .expect("more mail");
    let threads: Vec<String> = (1000..1600).map(|i| format!("b{i}")).collect();
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| shell.delete_threads(&threads, cx));
    app.cx.run_until_parked();
    assert_eq!(app.stored("1").len(), 609, "nothing is final yet");
    shell.update(app.cx, |shell, cx| shell.commit_removal(cx));
}

/// Runs the app until the first part of a removal is stored.
fn store_one_part(app: &mut App<'_>) {
    while app.ops().is_empty() {
        assert!(app.cx.executor().tick(), "nothing was stored");
    }
    assert_eq!(app.stored("1").len(), 359);
}

fn told_to_the_server(app: &App<'_>) -> Vec<i64> {
    let ops = app.ops();
    let uids = ops.iter().filter_map(|op| op["uids"].as_array()).flatten();
    let mut uids: Vec<i64> = uids.filter_map(serde_json::Value::as_i64).collect();
    uids.sort_unstable();
    uids
}

#[gpui::test]
fn a_large_removal_is_stored_in_the_background(cx: &mut TestAppContext) {
    let mut app = app(cx);
    delete_600(&mut app);
    assert_eq!(
        app.stored("1").len(),
        609,
        "the window does not wait for it"
    );
    store_one_part(&mut app);
    // A list that loads meanwhile does not show what is still to go.
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| shell.load_mailbox(cx));
    while app.stored("1").len() > 9 {
        assert!(app.cx.executor().tick(), "not everything was stored");
        assert_eq!(app.shown().len(), 8);
    }
    app.cx.run_until_parked();
    assert_eq!(app.shown().len(), 8);
    assert_eq!(app.stored("1"), ALL);
    assert_eq!(told_to_the_server(&app), (1000..1600).collect::<Vec<_>>());
    shell.read_with(app.cx, |shell, _| assert!(shell.mailbox.leaving.is_empty()));
}

#[gpui::test]
fn quitting_finishes_a_removal_and_stores_no_part_twice(cx: &mut TestAppContext) {
    let mut app = app(cx);
    delete_600(&mut app);
    store_one_part(&mut app);
    app.cx.cx.update(|cx| cx.shutdown());
    assert_eq!(app.stored("1"), ALL);
    // SQLite gives the ids of the deleted mails to these new ones.
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 599)
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,date)
                 SELECT 1, 1, 2000 + i, 'new' || i, i FROM n",
            )?)
        })
        .expect("new mail");
    app.cx.run_until_parked();
    assert_eq!(app.stored("thread_key LIKE 'new%'").len(), 600);
    assert_eq!(told_to_the_server(&app), (1000..1600).collect::<Vec<_>>());
}

#[gpui::test]
fn a_removal_that_fails_halfway_shows_the_rest_again(cx: &mut TestAppContext) {
    let mut app = app(cx);
    delete_600(&mut app);
    store_one_part(&mut app);
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON op_queue
                 BEGIN SELECT raise(ABORT, 'disk full'); END",
            )?)
        })
        .expect("trigger");
    app.cx.run_until_parked();
    // Each mail is either gone with an order to the server or still there.
    let stored = app.stored("1").len();
    let told = told_to_the_server(&app).len();
    assert_eq!(stored + told, 609);
    assert!(told < 600);
    assert_eq!(app.shown().len(), stored - 1, "all but the spam");
}
