use gpui::TestAppContext;

use crate::app::group_actions_tests::{App, app};
use crate::keyboard::Overlay;
use crate::lists::Mbox;

/// The mailbox of the group tests with the folders `Kunden/Müller` (11) and
/// `Projekte` (12), and a second account with one mail, `other`.
fn with_folders(cx: &mut TestAppContext) -> App<'_> {
    let mut app = app(cx);
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "INSERT INTO folders(id,account_id,path,delimiter) VALUES
                   (11,1,'Kunden/M&APw-ller','/'), (12,1,'Projekte','/');
                 INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,
                                      imap_port,smtp_host,smtp_port,created_at)
                 VALUES(2,'Home','home@example.invalid','imap','password','localhost',993,
                        'localhost',465,0);
                 INSERT INTO folders(id,account_id,path,special_use) VALUES(21,2,'INBOX','\\Inbox');
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,from_addr,date)
                 VALUES(2,21,1,'other','ann@example.invalid',1);",
            )?)
        })
        .expect("folders");
    reload(&mut app);
    app
}

fn reload(app: &mut App<'_>) {
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| shell.load_mailbox(cx));
    app.cx.run_until_parked();
}

fn overlay(app: &mut App<'_>) -> Option<Overlay> {
    app.shell
        .read_with(app.cx, |shell, cx| shell.state.read(cx).overlay)
}

/// What the server is asked to move. Opening a mail also marks it as read.
fn moves(app: &App<'_>) -> Vec<serde_json::Value> {
    let mut ops = app.ops();
    ops.retain(|op| op.get("add").is_none());
    ops
}

/// Picks a folder by typing.
fn type_folder(app: &mut App<'_>, name: &str) {
    assert_eq!(overlay(app), Some(Overlay::FolderMenu));
    app.cx.simulate_input(name);
    app.keys("enter");
}

#[gpui::test]
fn a_group_moves_into_the_folder_that_was_typed_and_back(cx: &mut TestAppContext) {
    let mut app = with_folders(cx);
    app.pick(&["t1", "t3", "t4"]);
    app.keys("o");
    type_folder(&mut app, "müller");
    assert_eq!(overlay(&mut app), None);
    assert_eq!(app.toast(), "3 moved to “Müller”.");
    assert_eq!(app.shown(), ["t0", "t2", "t5", "t6", "t7", "other"]);
    assert!(app.ops().is_empty(), "nothing is final yet");

    // The list has the keyboard again, and one undo brings all of them back.
    app.keys("z");
    assert_eq!(app.shown().len(), 9);
    assert_eq!(app.picked(), ["t1", "t3", "t4"]);
    app.wait_for_the_end_of_undo();
    assert!(app.ops().is_empty());

    app.keys("o");
    type_folder(&mut app, "kunden");
    app.wait_for_the_end_of_undo();
    let ops = app.ops();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0]["targetFolderId"], 11);
    assert_eq!(ops[0]["uids"], serde_json::json!([2, 4, 5]));
}

#[gpui::test]
fn escape_moves_nothing(cx: &mut TestAppContext) {
    let mut app = with_folders(cx);
    app.keys("j o escape");
    assert_eq!(overlay(&mut app), None);
    assert_eq!(app.shown().len(), 9);
    // The next letters are shortcuts again, not text for the menu.
    app.keys("j");
    assert_eq!(app.open().as_deref(), Some("t2"));
}

#[gpui::test]
fn mails_of_two_accounts_do_not_move_together(cx: &mut TestAppContext) {
    let mut app = with_folders(cx);
    app.pick(&["t1", "other"]);
    app.keys("o");
    assert_eq!(overlay(&mut app), None);
    assert!(app.toast().starts_with("These emails belong"));
    // The second account has only its inbox.
    app.pick(&["other"]);
    app.keys("o");
    assert_eq!(overlay(&mut app), None);
    assert_eq!(app.toast(), "This account has no other folder yet.");
}

#[gpui::test]
fn older_mails_stay_in_the_folder_they_were_filed_in(cx: &mut TestAppContext) {
    let mut app = with_folders(cx);
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,date)
                 VALUES(1,12,70,'t1',1), (1,5,71,'t1',2);",
            )?)
        })
        .expect("older mail");
    app.pick(&["t1"]);
    app.keys("e");
    app.wait_for_the_end_of_undo();
    assert_eq!(app.stored("folder_id = 12 AND uid = 70"), ["t1"]);
    assert_eq!(app.stored("folder_id = 5"), ["t1"]);
    assert_eq!(app.ops().len(), 1);

    // From its folder it can go back to the inbox.
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| {
        shell.mailbox.folder_id = Some(12);
        shell.load_mailbox(cx);
    });
    app.cx.run_until_parked();
    assert_eq!(app.shown(), ["t1"]);
    app.pick(&["t1"]);
    app.keys("o");
    type_folder(&mut app, "inbox");
    app.wait_for_the_end_of_undo();
    let ops = app.ops();
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[1]["targetFolderId"], 1);
    assert_eq!(ops[1]["uids"], serde_json::json!([70]));
}

/// SQLite used to give the id of the newest mail out again.
#[gpui::test]
fn a_waiting_move_never_hits_a_mail_that_came_later(cx: &mut TestAppContext) {
    let mut app = with_folders(cx);
    app.pick(&["other"]);
    app.keys("backspace");
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "DELETE FROM messages WHERE thread_key = 'other';
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,from_addr,date)
                 VALUES(2,21,2,'fresh','bob@example.invalid',5000);",
            )?)
        })
        .expect("deleted on the phone, then new mail");
    app.wait_for_the_end_of_undo();
    assert_eq!(app.stored("thread_key = 'fresh'"), ["fresh"]);
    assert_eq!(moves(&app), Vec::<serde_json::Value>::new());
}

#[gpui::test]
fn sent_mail_can_be_filed_too(cx: &mut TestAppContext) {
    let mut app = with_folders(cx);
    app.db
        .write(|tx| {
            Ok(tx.execute(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,date)
                 VALUES(1,5,71,'mine',2)",
                [],
            )?)
        })
        .expect("sent mail");
    let shell = app.shell.clone();
    shell.update(app.cx, |shell, cx| shell.show_mailbox(Mbox::Sent, cx));
    app.cx.run_until_parked();
    app.keys("j");
    app.pick(&["mine"]);
    app.keys("o");
    type_folder(&mut app, "projekte");
    app.keys("z");
    assert_eq!(app.toast(), "Undone.");
    app.keys("o");
    type_folder(&mut app, "projekte");
    app.wait_for_the_end_of_undo();
    assert_eq!(moves(&app)[0]["targetFolderId"], 12);
}

#[gpui::test]
fn the_sidebar_lists_folders_that_hold_mail_of_the_user(cx: &mut TestAppContext) {
    let app = with_folders(cx);
    app.db
        .write(|tx| {
            Ok(tx.execute_batch(
                "UPDATE folders SET sync_mode = 'off' WHERE id = 12;
                 INSERT INTO folders(id,account_id,path,sync_mode,gone)
                 VALUES(13,1,'Alt','off',1), (14,1,'Leer','off',1);
                 INSERT INTO messages(account_id,folder_id,uid,thread_key,date)
                 VALUES(1,13,1,'old',2);",
            )?)
        })
        .expect("folders");
    let shell = app.shell.clone();
    let settings = shell.read_with(app.cx, |shell, _| shell.settings.clone());
    settings.update(app.cx, |settings, cx| {
        settings.state.show_folders = true;
        cx.notify();
    });
    app.cx.run_until_parked();
    let bar = shell.read_with(app.cx, |shell, _| shell.sidebar.clone());
    let (shown, tree) = bar.read_with(app.cx, |bar, _| (bar.show_folders, bar.folder_tree.clone()));
    assert!(shown && tree.show_user_folders);
    let mut names: Vec<_> = tree.folders.iter().map(|f| f.name.as_str()).collect();
    names.retain(|name| ["Müller", "Projekte", "Alt", "Leer"].contains(name));
    assert_eq!(names, ["Alt", "Müller"]);
}
