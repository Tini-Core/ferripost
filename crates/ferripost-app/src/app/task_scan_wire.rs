//! "Scan for tasks" and the suggestions in the task list.

use ferripost_ai::task_scan;
use ferripost_core::AppEvent;
use ferripost_core::i18n::StringKey;
use ferripost_db::repos;
use gpui::Context;
use tokio_util::sync::CancellationToken;

use crate::lists::task_suggestions::{Scan, Suggestion, SuggestionEvent};
use crate::shell::Shell;

/// More would be a second inbox. The next ones follow as these are decided.
const SHOWN: usize = 50;
const YEAR_MS: i64 = 365 * 24 * 3_600_000;

fn now_ms() -> i64 {
    chrono::Local::now().timestamp_millis()
}

impl Shell {
    pub(super) fn connect_task_scan(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.tasks_list,
            |shell, _, event: &SuggestionEvent, cx| match event {
                SuggestionEvent::Scan => shell.scan_for_tasks(cx),
                SuggestionEvent::StopScan => shell.stop_task_scan(cx),
                SuggestionEvent::Open(key) => shell.jump_to_thread(key, cx),
                SuggestionEvent::Accept(key) => shell.decide_suggestion(key, true, cx),
                SuggestionEvent::Dismiss(key) => shell.decide_suggestion(key, false, cx),
            },
        )
        .detach();
        self.show_task_scan(cx);
    }

    /// Reads the mail of the last year for tasks, if there is a model for it.
    pub(crate) fn scan_for_tasks(&mut self, cx: &mut Context<Self>) {
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let services = self.services.clone();
        let started = runtime.spawn(async move {
            let enabled = services
                .db()
                .read_err(|conn| repos::get_setting(conn, "ai.enabled"))?;
            if enabled.as_deref() == Some("0")
                || !services
                    .ai_queue()
                    .has_model(&CancellationToken::new())
                    .await?
            {
                return Ok(None);
            }
            let total = services
                .db()
                .write_err(|tx| task_scan::start(tx, now_ms()))?;
            if total > 0 {
                services.pace.set_requested(true);
                services.events().publish(AppEvent::TaskScanRequested);
            }
            Ok::<_, ferripost_core::AppError>(Some(total))
        });
        cx.spawn(async move |shell, cx| {
            let started = started.await;
            let _ = shell.update(cx, |shell, cx| match started {
                Ok(Ok(Some(0))) => shell.toast_key(StringKey::TaskScanNothing, cx),
                Ok(Ok(Some(_))) => shell.show_task_scan(cx),
                Ok(Ok(None)) => shell.toast_key(StringKey::TaskScanNoModel, cx),
                Ok(Err(_)) | Err(_) => shell.read_failed(cx),
            });
        })
        .detach();
    }

    fn stop_task_scan(&mut self, cx: &mut Context<Self>) {
        if self.services.db().write_err(task_scan::end).is_err() {
            self.save_failed(cx);
            return;
        }
        self.services.pace.set_requested(false);
        // Without this the end would be announced as if all was read.
        self.tasks_list.update(cx, |list, cx| {
            list.scan = None;
            cx.notify();
        });
        self.show_task_scan(cx);
    }

    /// Reads how far the scan is and what Ferris suggests, in the background.
    pub(crate) fn show_task_scan(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let read = cx.background_executor().spawn(async move {
            db.read_err(|conn| {
                let scan = task_scan::progress(conn)?;
                let found = repos::open_task_suggestions(conn, now_ms() - YEAR_MS, SHOWN)?;
                Ok::<_, ferripost_db::DbError>((scan, found))
            })
        });
        self.assistant.task_scan = Some(cx.spawn(async move |shell, cx| {
            let read = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let (scan, found) = match read {
                    Ok(read) => read,
                    Err(error) => {
                        eprintln!("task suggestions unavailable: {error}");
                        return;
                    }
                };
                let ended = shell.tasks_list.update(cx, |list, cx| {
                    let ended = list.scan.is_some() && scan.is_none();
                    list.scan = scan.map(|scan| Scan {
                        done: scan.done,
                        total: scan.total,
                    });
                    list.suggestions = found
                        .into_iter()
                        .map(|open| Suggestion {
                            thread_key: open.thread_key,
                            title: open.task.label,
                            due: open.task.due,
                            subject: open.subject,
                        })
                        .collect();
                    cx.notify();
                    ended
                });
                if ended {
                    shell.toast_key(StringKey::TaskScanDone, cx);
                }
            });
        }));
    }

    fn decide_suggestion(&mut self, thread_key: &str, accept: bool, cx: &mut Context<Self>) {
        let decided = self
            .services
            .db()
            .write_err(|tx| repos::decide_task_suggestion(tx, thread_key, accept, now_ms()));
        if decided.is_err() {
            self.save_failed(cx);
            return;
        }
        self.tasks_list.update(cx, |list, cx| {
            list.suggestions
                .retain(|open| open.thread_key != thread_key);
            cx.notify();
        });
        if accept {
            super::caldav::sync_tasks_soon(&self.services);
            self.toast_key(StringKey::InYourTasks, cx);
        }
        // Loads the suggestions as well.
        self.load_tasks(cx);
        self.load_mailbox(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
    use crate::shell::ShellView;
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn suggestions_are_decided_in_the_task_list(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, _lock, _db) = test_services(&dir).expect("services");
        seed_mail(services.db()).expect("seed");
        services
            .db()
            .write(|tx| {
                tx.execute(
                    "UPDATE messages SET date = ?1, to_json = (SELECT json_array(json_object(
                       'address', a.email)) FROM accounts a WHERE a.id = messages.account_id)",
                    [now_ms()],
                )?;
                Ok(tx.execute(
                    "INSERT OR REPLACE INTO ai_annotations
                       (message_id, category, priority, action_items_json, needs_reply, model,
                        prompt_version, created_at)
                     SELECT min(id), 'work', 4, '[{\"title\":\"Send the plan\"}]', 1, 'test', 1, 1
                     FROM messages GROUP BY thread_key LIMIT 2",
                    [],
                )?)
            })
            .expect("annotations");
        let (shell, cx) = test_shell(cx, services.clone());
        cx.simulate_resize(size(px(1440.), px(900.)));
        shell.update(cx, |shell, cx| shell.set_view(ShellView::Tasks, cx));
        cx.run_until_parked();
        let titles = |cx: &mut gpui::VisualTestContext| {
            shell.read_with(cx, |shell, cx| shell.tasks_list.read(cx).suggestions.len())
        };
        let before = titles(cx);
        assert!(before > 0, "the suggestion is shown");
        let tasks = || {
            services
                .db()
                .read(|conn| {
                    Ok(conn.query_row(
                        "SELECT count(*) FROM tasks WHERE title = 'Send the plan' AND status = 'open'",
                        [],
                        |row| row.get::<_, i64>(0),
                    )?)
                })
                .expect("tasks")
        };
        assert_eq!(tasks(), 0);
        let accept = cx
            .debug_bounds("task-suggestion-accept-0")
            .expect("the button is visible");
        cx.simulate_click(accept.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(tasks(), 1);
        assert_eq!(titles(cx), before - 1);
        // The button did not open the mail as well.
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.view(cx), ShellView::Tasks);
        });
    }

    #[gpui::test]
    fn a_scan_shows_its_progress_and_stops(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, _lock, _db) = test_services(&dir).expect("services");
        seed_mail(services.db()).expect("seed");
        let total = services
            .db()
            .write_err(|tx| {
                tx.execute(
                    "UPDATE messages SET date = ?1, body_state = 'full'",
                    [now_ms()],
                )?;
                tx.execute("UPDATE folders SET special_use = '\\Inbox'", [])?;
                tx.execute("DELETE FROM ai_annotations", [])?;
                task_scan::start(tx, now_ms())
            })
            .expect("scan");
        assert!(total > 0);
        let (shell, cx) = test_shell(cx, services.clone());
        cx.simulate_resize(size(px(1440.), px(900.)));
        shell.update(cx, |shell, cx| shell.set_view(ShellView::Tasks, cx));
        cx.run_until_parked();
        let scan = |cx: &mut gpui::VisualTestContext| {
            shell.read_with(cx, |shell, cx| shell.tasks_list.read(cx).scan)
        };
        assert_eq!(scan(cx), Some(Scan { done: 0, total }));
        let stop = cx.debug_bounds("task-scan-stop").expect("stop button");
        cx.simulate_click(stop.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(scan(cx), None);
        assert!(cx.debug_bounds("task-scan-start").is_some());
        let left = services.db().read_err(task_scan::progress);
        assert_eq!(left.expect("progress"), None);
    }
}
