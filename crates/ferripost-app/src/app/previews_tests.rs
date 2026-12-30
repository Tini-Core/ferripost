use super::*;

use std::cell::RefCell;

use gpui::{Entity, TestAppContext, VisualTestContext};

use crate::app::wiring_tests::{seed_mail, test_services, test_shell};

/// Remembers what it was asked to show.
#[derive(Default)]
struct TestPanel {
    shown: RefCell<Option<PathBuf>>,
    refuses: bool,
}

impl PreviewPanel for TestPanel {
    fn show(&self, file: &Path) -> Result<(), AppError> {
        if self.refuses {
            return Err(AppError::Unavailable);
        }
        self.shown.replace(Some(file.to_owned()));
        Ok(())
    }

    fn shows(&self, file: &Path) -> bool {
        self.shown.borrow().as_deref() == Some(file)
    }

    fn close(&self) {
        self.shown.replace(None);
    }
}

struct Desk {
    dir: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
    panel: Rc<TestPanel>,
    shell: Entity<Shell>,
    message: i64,
}

impl Desk {
    fn start(cx: &mut TestAppContext, panel: TestPanel) -> (Self, &mut VisualTestContext) {
        let dir = tempfile::tempdir().expect("dir");
        let (services, _, db) = test_services(&dir).expect("services");
        seed_mail(&db).expect("mail");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        services.set_tokio(runtime.handle().clone());
        let message = db
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT id FROM messages WHERE thread_key = 'thread-1' LIMIT 1",
                    [],
                    |row| row.get(0),
                )?)
            })
            .expect("message");
        let panel = Rc::new(panel);
        let (shell, cx) = test_shell(cx, services);
        shell.update(cx, |shell, cx| {
            shell.previews = Previews::with_panel(panel.clone());
            shell.open_thread("thread-1".to_owned(), cx);
        });
        cx.run_until_parked();
        let desk = Self {
            dir,
            runtime,
            panel,
            shell,
            message,
        };
        (desk, cx)
    }

    /// Clicks an attachment with this name and content.
    fn click(&self, name: &str, content: &[u8], cx: &mut VisualTestContext) {
        let path = self.dir.path().join("content");
        std::fs::write(&path, content).expect("content");
        self.shell.update(cx, |shell, cx| {
            let id = shell
                .services
                .db()
                .write(|tx| {
                    tx.execute(
                        "INSERT INTO attachments (message_id, part_id, filename, local_path)
                         VALUES (?1, '2', ?2, ?3)",
                        rusqlite::params![self.message, name, path.to_string_lossy()],
                    )?;
                    Ok(tx.last_insert_rowid())
                })
                .expect("attachment");
            shell.preview_attachment(0, id, cx);
        });
        cx.run_until_parked();
    }

    /// Lets the file arrive.
    fn arrive(&self, cx: &mut VisualTestContext) {
        self.runtime.block_on(async {
            tokio::time::sleep(Duration::from_millis(100)).await;
        });
        cx.run_until_parked();
    }

    fn open(&self, name: &str, content: &[u8], cx: &mut VisualTestContext) -> Option<PathBuf> {
        self.click(name, content, cx);
        self.arrive(cx);
        self.panel.shown.borrow().clone()
    }
}

fn mode(path: &Path) -> u32 {
    let file = std::fs::metadata(path).expect("metadata");
    file.permissions().mode() & 0o777
}

#[gpui::test]
fn a_click_shows_the_file_with_its_name_and_nobody_else_can_read_it(cx: &mut TestAppContext) {
    let (desk, cx) = Desk::start(cx, TestPanel::default());
    let file = desk.open("Vertrag.pdf", b"%PDF-1.7", cx).expect("shown");
    assert_eq!(file.file_name().expect("name"), "Vertrag.pdf");
    assert_eq!(std::fs::read(&file).expect("file"), b"%PDF-1.7");
    assert_eq!(mode(&file), 0o400);
    assert_eq!(mode(file.parent().expect("folder")), 0o500);
    assert!(!cx.did_prompt_for_new_path());
}

#[gpui::test]
fn a_file_without_a_safe_preview_asks_where_to_save_it(cx: &mut TestAppContext) {
    let (desk, cx) = Desk::start(cx, TestPanel::default());
    assert_eq!(desk.open("page.html", b"<p>", cx), None);
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| None);
    // A web page that calls itself a document.
    assert_eq!(desk.open("offer.doc", b"<html>", cx), None);
    assert!(cx.did_prompt_for_new_path());
}

#[gpui::test]
fn a_closed_preview_is_removed_after_a_moment(cx: &mut TestAppContext) {
    let (desk, cx) = Desk::start(cx, TestPanel::default());
    let first = desk.open("a.txt", b"a", cx).expect("shown");
    let second = desk.open("b.txt", b"b", cx).expect("shown");
    assert!(first.exists(), "another program may be reading it");
    let pass = |times: u32, cx: &mut VisualTestContext| {
        for _ in 0..times {
            cx.executor().advance_clock(CHECK_INTERVAL);
            cx.run_until_parked();
        }
    };
    pass(5, cx);
    assert!(!first.exists());
    assert!(second.exists(), "still on the screen");
    desk.panel.close();
    pass(1, cx);
    assert!(second.exists());
    pass(1, cx);
    assert!(!second.exists());
}

#[gpui::test]
fn nothing_stays_when_the_window_closes_or_the_app_locks(cx: &mut TestAppContext) {
    let (desk, cx) = Desk::start(cx, TestPanel::default());
    let file = desk.open("a.txt", b"a", cx).expect("shown");
    desk.shell.update(cx, |shell, cx| shell.window_closed(cx));
    assert!(!file.parent().expect("folder").exists());
    assert_eq!(*desk.panel.shown.borrow(), None);

    let file = desk.open("a.txt", b"a", cx).expect("shown");
    // The lock drops the whole shell.
    desk.shell
        .update(cx, |shell, _| drop(std::mem::take(&mut shell.previews)));
    assert!(!file.parent().expect("folder").exists());
    assert_eq!(*desk.panel.shown.borrow(), None);
}

#[gpui::test]
fn a_late_file_does_not_disturb_the_user_elsewhere(cx: &mut TestAppContext) {
    let (desk, cx) = Desk::start(cx, TestPanel::default());
    desk.click("a.txt", b"a", cx);
    desk.shell
        .update(cx, |shell, cx| shell.set_view(ShellView::Calendar, cx));
    desk.arrive(cx);
    assert_eq!(*desk.panel.shown.borrow(), None);

    // Of two quick clicks only the last one counts.
    desk.shell
        .update(cx, |shell, cx| shell.set_view(ShellView::Inbox, cx));
    desk.click("a.txt", b"a", cx);
    let shown = desk.open("b.txt", b"b", cx).expect("shown");
    assert_eq!(shown.file_name().expect("name"), "b.txt");
}

#[gpui::test]
fn a_failure_is_told_and_leaves_no_file(cx: &mut TestAppContext) {
    let refusing = TestPanel {
        refuses: true,
        ..TestPanel::default()
    };
    let (desk, cx) = Desk::start(cx, refusing);
    assert_eq!(desk.open("a.txt", b"a", cx), None);
    desk.shell.read_with(cx, |shell, _| {
        assert!(shell.previews.folders.is_empty());
        let told = format!("{:?}", shell.toasts.current);
        assert!(told.contains("Could not open a.txt"), "{told}");
    });
}

#[test]
fn leftovers_can_be_removed() {
    let base = tempfile::tempdir().expect("dir");
    let folder = base.path().join("preview");
    write_file(&folder, "a.txt", b"a").expect("file");
    assert!(
        write_file(&folder, "a.txt", b"b").is_err(),
        "never replaced"
    );
    remove_folder(&folder);
    assert!(!folder.exists());
}
