//! The measurements in Settings › Help: shows them, and does what the user
//! asks for.

use std::sync::{Arc, PoisonError};

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::performance;
use gpui::{BorrowAppContext as _, Context};

use super::diagnostics::{Measured, archive, run_benchmark};
use super::performance::Monitor;
use crate::settings_ui::rows::SettingsPageId;
use crate::settings_ui::{DiagnosticsAction, DiagnosticsJob, PerformanceView};
use crate::shell::{Shell, ShellView};

const SETTING: &str = "diagnostics.enabled";
const SHOWN_ROWS: usize = 8;

/// Whether the user wants the detailed measurements. They are on by default.
pub fn is_enabled(services: &super::services::LiveAppServices) -> bool {
    let stored = services
        .db()
        .read(|conn| ferripost_db::repos::get_setting(conn, SETTING));
    !matches!(stored, Ok(Some(value)) if value == "0")
}

impl Shell {
    pub(crate) fn connect_diagnostics(&mut self, cx: &mut Context<Self>) {
        cx.observe_global::<Monitor>(|shell, cx| shell.refresh_performance(cx))
            .detach();
        cx.observe(&self.settings, |shell, settings, cx| {
            // Opening the panel shows numbers at once, not after five seconds.
            let empty = settings.read(cx).performance.budgets.results.is_empty();
            if empty && shell.shows_performance(cx) {
                shell.refresh_performance(cx);
            }
        })
        .detach();
    }

    fn shows_performance(&self, cx: &Context<Self>) -> bool {
        let settings = self.settings.read(cx);
        self.view(cx) == ShellView::Settings
            && settings.page == SettingsPageId::Help
            && settings.state.expert
    }

    /// Copies the newest numbers into the panel while it is on the screen.
    pub(super) fn refresh_performance(&mut self, cx: &mut Context<Self>) {
        if !self.shows_performance(cx) {
            return;
        }
        let (measuring, mut timings, budgets) =
            performance(|p| (p.timings.enabled, p.timings.snapshot(), p.budgets.report()));
        timings.operations.truncate(SHOWN_ROWS);
        timings.slow.truncate(SHOWN_ROWS);
        let monitor = cx.try_global::<Monitor>();
        if let Some(monitor) = monitor {
            monitor.watched.set(true);
        }
        let view = PerformanceView {
            measuring,
            latest: monitor.and_then(|monitor| monitor.samples().back().cloned()),
            samples: monitor.map_or(0, |monitor| monitor.samples().len()),
            earlier_sessions: monitor.map_or(0, |monitor| monitor.earlier_sessions().len()),
            budgets,
            operations: timings.operations,
            slow: timings.slow,
        };
        self.settings.update(cx, |settings, cx| {
            settings.performance = view;
            cx.notify();
        });
    }

    pub(super) fn handle_diagnostics_action(
        &mut self,
        action: DiagnosticsAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            DiagnosticsAction::Measure(on) => {
                performance(|p| p.timings.enabled = on);
                let value = if on { "1" } else { "0" };
                self.save_setting(cx, |tx| {
                    ferripost_db::repos::set_setting(tx, SETTING, value)
                });
                self.refresh_performance(cx);
            }
            DiagnosticsAction::RunBenchmark => {
                let services = Arc::clone(&self.services);
                let run = cx
                    .background_executor()
                    .spawn(async move { run_benchmark(&services) });
                cx.spawn(async move |shell, cx| {
                    let result = run.await;
                    let _ = shell.update(cx, |shell, cx| {
                        shell.settings.update(cx, |settings, cx| {
                            settings.benchmark = Some(result);
                            settings.diagnostics_job = DiagnosticsJob::None;
                            cx.notify();
                        });
                        shell.refresh_performance(cx);
                    });
                })
                .detach();
            }
            DiagnosticsAction::Export { with_benchmark } => {
                self.export_diagnostics(with_benchmark, cx);
            }
            DiagnosticsAction::Clear => {
                let cleared = if cx.has_global::<Monitor>() {
                    cx.update_global(|monitor: &mut Monitor, _| monitor.clear())
                } else {
                    performance(|p| p.clear());
                    Ok(())
                };
                self.services
                    .error_log
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clear();
                self.settings.update(cx, |settings, cx| {
                    settings.benchmark = None;
                    settings.state.error_count = 0;
                    cx.notify();
                });
                self.refresh_performance(cx);
                if cleared.is_ok() {
                    self.toast_key(StringKey::DiagCleared, cx);
                } else {
                    self.save_failed(cx);
                }
            }
        }
    }

    /// Writes the archive to a file that the user picks.
    fn export_diagnostics(&mut self, with_benchmark: bool, cx: &mut Context<Self>) {
        let folder = super::keys_wire::home_folder("Downloads");
        let stamp = chrono::Local::now().format("%Y-%m-%d-%H%M");
        let name = format!("ferripost-diagnostics-{stamp}.zip");
        let target = cx.prompt_for_new_path(&folder, Some(&name));
        let services = Arc::clone(&self.services);
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(path))) = target.await else {
                return;
            };
            let started = shell.update(cx, |shell, cx| {
                shell.settings.update(cx, |settings, cx| {
                    settings.diagnostics_job = DiagnosticsJob::Export;
                    cx.notify();
                });
                let monitor = cx.try_global::<Monitor>();
                Measured {
                    samples: monitor
                        .map(|monitor| monitor.samples().iter().cloned().collect())
                        .unwrap_or_default(),
                    earlier_sessions: monitor.map(Monitor::earlier_sessions).unwrap_or_default(),
                    errors: services
                        .error_log
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .list()
                        .into_iter()
                        .cloned()
                        .collect(),
                    benchmark: shell.settings.read(cx).benchmark.clone(),
                }
            });
            let Ok(mut measured) = started else {
                return;
            };
            let file = path.clone();
            let (benchmark, written) = cx
                .background_executor()
                .spawn(async move {
                    if with_benchmark {
                        measured.benchmark = Some(run_benchmark(&services));
                    }
                    let written = archive(&services, &measured)
                        .and_then(|bytes| std::fs::write(&file, bytes));
                    (measured.benchmark, written)
                })
                .await;
            let _ = shell.update(cx, |shell, cx| {
                shell.settings.update(cx, |settings, cx| {
                    settings.benchmark = benchmark;
                    settings.diagnostics_job = DiagnosticsJob::None;
                    cx.notify();
                });
                shell.refresh_performance(cx);
                if written.is_err() {
                    shell.toast_key(StringKey::DiagExportFailed, cx);
                    return;
                }
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                let lang = shell.state.read(cx).language;
                let text = fmt(lang, StringKey::DiagExported, &[("file", &file)]);
                shell.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use ferripost_core::{LoadSample, Pool};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::super::performance::STORE_IN_TESTS;
    use super::super::wiring_tests::{seed_mail, test_services, test_shell};
    use super::*;
    use crate::settings_ui::rows::SettingsPageId;

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let button = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
    }

    fn count(pool: Pool) -> usize {
        let report = performance(|p| p.budgets.report());
        let found = report.pools.iter().find(|summary| summary.pool == pool);
        found.map_or(0, |summary| summary.count)
    }

    #[gpui::test]
    fn the_panel_measures_exports_and_deletes(cx: &mut TestAppContext) {
        let _store = STORE_IN_TESTS.lock();
        let dir = tempfile::tempdir().expect("dir");
        let (services, _lock, db) = test_services(&dir).expect("services");
        seed_mail(&db).expect("seed");
        let folder = dir.path().join("diagnostics");
        std::fs::create_dir(&folder).expect("folder");
        std::fs::write(folder.join("session-1.json"), "{}").expect("session");
        cx.update(|cx| {
            let mut monitor = Monitor::new(folder.clone());
            monitor.add(LoadSample {
                at_ms: 1,
                cpu_percent: Some(12.),
                memory_mb: Some(150.),
                main_thread_p99_ms: Some(1.),
                main_thread_max_ms: Some(2.),
                sql_calls: 3,
                sql_ms: 4.,
            });
            cx.set_global(monitor);
        });
        performance(|p| p.timings.enabled = true);
        let (shell, cx) = test_shell(cx, services);
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(3_000.)));
        let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
        shell.update(cx, |shell, cx| shell.set_view(ShellView::Settings, cx));
        settings.update(cx, |settings, cx| {
            settings.page = SettingsPageId::Help;
            settings.state.expert = true;
            cx.notify();
        });
        cx.run_until_parked();
        for part in ["diag-live", "diag-budgets", "diag-operations"] {
            assert!(cx.debug_bounds(part).is_some(), "{part}");
        }
        settings.read_with(cx, |settings, _| {
            assert!(settings.performance.measuring);
            assert_eq!(settings.performance.earlier_sessions, 1);
        });

        click(cx, "diag-bench");
        assert!(cx.debug_bounds("diag-bench-results").is_some());
        settings.read_with(cx, |settings, _| {
            assert_eq!(settings.diagnostics_job, DiagnosticsJob::None);
        });

        click(cx, "diag-export");
        assert!(cx.did_prompt_for_new_path());
        let file = dir.path().join("numbers.zip");
        let chosen = file.clone();
        cx.simulate_new_path_selection(move |_| Some(chosen));
        cx.run_until_parked();
        assert!(std::fs::read(&file).expect("file").starts_with(b"PK"));

        // Without the switch nothing more is measured, also after a restart.
        click(cx, "diag-measure");
        assert!(!performance(|p| p.timings.enabled));
        shell.read_with(cx, |shell, _| assert!(!is_enabled(&shell.services)));
        click(cx, "diag-measure");
        shell.read_with(cx, |shell, _| assert!(is_enabled(&shell.services)));

        click(cx, "diag-clear");
        assert!(!folder.exists());
        settings.read_with(cx, |settings, _| {
            assert!(settings.benchmark.is_none());
            assert_eq!(settings.performance.samples, 0);
            assert_eq!(settings.performance.earlier_sessions, 0);
        });
    }

    #[gpui::test]
    fn clicks_are_timed_until_they_are_painted(cx: &mut TestAppContext) {
        let _store = STORE_IN_TESTS.lock();
        let dir = tempfile::tempdir().expect("dir");
        let (services, _lock, db) = test_services(&dir).expect("services");
        seed_mail(&db).expect("seed");
        let (shell, cx) = test_shell(cx, services);
        cx.run_until_parked();
        // Times belong to a launch.
        performance(|p| p.budgets.begin_launch(false, 1));
        let (switches, mails) = (count(Pool::FolderSwitch), count(Pool::ThreadOpen));
        shell.update(cx, |shell, cx| {
            shell.show_mailbox(crate::lists::Mbox::Inbox, cx);
        });
        cx.run_until_parked();
        assert_eq!(count(Pool::FolderSwitch), switches + 1);
        let key = shell.read_with(cx, |shell, cx| {
            shell.inbox_list.read(cx).rows[0].thread_key.clone()
        });
        shell.update(cx, |shell, cx| shell.open_from_list(key.clone(), cx));
        cx.run_until_parked();
        // The text is still on the server, so nobody can read the mail yet.
        assert_eq!(count(Pool::ThreadOpen), mails);
        db.write(|tx| Ok(tx.execute("UPDATE messages SET body_state = 'full'", [])?))
            .expect("text");
        shell.update(cx, |shell, cx| shell.load_mailbox(cx));
        cx.run_until_parked();
        assert_eq!(count(Pool::ThreadFetch), 1);
        shell.update(cx, |shell, cx| shell.open_from_list(key, cx));
        cx.run_until_parked();
        assert_eq!(count(Pool::ThreadOpen), mails + 1);
        // A refresh in the background is not a click.
        shell.update(cx, |shell, cx| shell.load_mailbox(cx));
        cx.run_until_parked();
        assert_eq!(count(Pool::FolderSwitch), switches + 1);
        assert_eq!(count(Pool::ThreadOpen), mails + 1);
    }
}
