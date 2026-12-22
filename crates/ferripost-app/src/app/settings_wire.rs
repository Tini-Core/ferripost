//! Composition-root wiring for all `SettingsAction` events emitted by
//! `SettingsView`: manual update check, account rename/color/syncRange/reauth,
//! SignatureEditor persistence, WritingStyleRows, Ferris health/providers/task
//! models, Mail rules, Calendar/CardDAV/Tasks/Invitations, Privacy PGP/S/MIME,
//! NetworkConnections, and DiagnosticsPanel.

use ferripost_core::i18n::{self, StringKey, t};
use ferripost_db::DbError;
use gpui::Context;
use rusqlite::Transaction;
use tokio_util::sync::CancellationToken;

use crate::keyboard::Overlay;
use crate::settings_ui::SettingsAction;
use crate::shell::{LIST, RAIL, Shell};

use super::background::updates::{UpdateCheckOutcome, check_updates_now};
use super::diagnostics;

impl Shell {
    /// Subscribes to `SettingsAction` and hydrates all live Settings panels.
    pub(crate) fn connect_settings_actions(&mut self, cx: &mut Context<Self>) {
        self.hydrate_settings_panels(cx);
        cx.subscribe(&self.settings, |shell, _, action: &SettingsAction, cx| {
            shell.handle_settings_action(action.clone(), cx);
        })
        .detach();
    }

    fn handle_settings_action(&mut self, action: SettingsAction, cx: &mut Context<Self>) {
        match action {
            SettingsAction::CheckUpdatesNow => {
                let Some(rt) = self.services.tokio() else {
                    self.settings.update(cx, |v, cx| {
                        v.state.update_checking = false;
                        cx.notify();
                    });
                    return;
                };
                let services = self.services.clone();
                let settings = self.settings.clone();
                let work = rt.spawn(async move {
                    check_updates_now(&services, &CancellationToken::new()).await
                });
                cx.spawn(async move |_, cx| {
                    let res = work.await.unwrap_or(UpdateCheckOutcome::Error);
                    let _ = settings.update(cx, |v, cx| {
                        let lang = v.state.language;
                        v.state.update_checking = false;
                        v.state.update_status = Some(match res {
                            UpdateCheckOutcome::UpToDate => {
                                t(lang, StringKey::UpdateUpToDate).into()
                            }
                            UpdateCheckOutcome::Available(ver) => {
                                i18n::fmt(lang, StringKey::UpdateAvailable, &[("v", &ver)])
                            }
                            UpdateCheckOutcome::Suppressed => {
                                t(lang, StringKey::SetAutoUpdateLocalOnly).into()
                            }
                            UpdateCheckOutcome::Error => t(lang, StringKey::ErrorState).into(),
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
            SettingsAction::Keys(action) => self.handle_key_action(action, cx),
            SettingsAction::DiagnosticsRunBenchmark => {
                let db = self.services.db().clone();
                let settings = self.settings.clone();
                let run = cx
                    .background_executor()
                    .spawn(async move { diagnostics::run_sql_benchmarks(&db) });
                cx.spawn(async move |_, cx| {
                    let rows = run.await;
                    let _ = settings.update(cx, |v, cx| {
                        v.diagnostics.benchmark_running = false;
                        v.diagnostics.benchmarks = rows;
                        cx.notify();
                    });
                })
                .detach();
            }
            SettingsAction::DiagnosticsExport => self.export_diagnostics(cx),
            SettingsAction::ResetPaneWidths => {
                self.change(cx, |state| {
                    state.list_width = LIST;
                    state.rail_width = RAIL;
                });
                self.persist_pane_widths(cx);
            }
            SettingsAction::ShowHelp => self.show_overlay(Some(Overlay::Help), cx),
            SettingsAction::ReportProblem => {
                self.report_problem.update(cx, |dialog, cx| dialog.open(cx));
            }
            SettingsAction::Account(action) => self.handle_account_action(action, cx),
            SettingsAction::Style(action) => self.handle_style_action(action, cx),
            SettingsAction::Ai(action) => self.handle_ai_action(action, cx),
            SettingsAction::Rule(action) => self.handle_rule_action(action, cx),
            SettingsAction::Calendar(action) => self.handle_calendar_action(action, cx),
        }
    }

    /// Stores a change of the settings. Tells the user when that fails.
    #[track_caller]
    pub(super) fn save_setting<T>(
        &mut self,
        cx: &mut Context<Self>,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> bool {
        let saved = self.services.db().write_err(write).is_ok();
        if !saved {
            self.save_failed(cx);
        }
        saved
    }

    /// Like [`Self::save_setting`] for what the page already shows as done. It
    /// shows the stored state again when that is not so.
    #[track_caller]
    pub(super) fn save_switch<T>(
        &mut self,
        cx: &mut Context<Self>,
        write: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) {
        if !self.save_setting(cx, write) {
            self.hydrate_settings_panels(cx);
        }
    }

    /// Writes the measurements to a file that the user picks.
    fn export_diagnostics(&mut self, cx: &mut Context<Self>) {
        let folder = super::keys_wire::home_folder("Downloads");
        let day = chrono::Local::now().format("%Y-%m-%d");
        let name = format!("ferripost-diagnostics-{day}.json");
        let target = cx.prompt_for_new_path(&folder, Some(&name));
        let snapshot = self.settings.read(cx).diagnostics.clone();
        let db = self.services.db().clone();
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(path))) = target.await else {
                return;
            };
            let file = path.clone();
            let written = cx
                .background_executor()
                .spawn(async move { diagnostics::export(&db, snapshot, &file) })
                .await;
            let _ = shell.update(cx, |shell, cx| {
                let lang = shell.state.read(cx).language;
                let text = if written.is_ok() {
                    let file = path.file_name().unwrap_or_default().to_string_lossy();
                    i18n::fmt(lang, StringKey::DiagExported, &[("file", &file)])
                } else {
                    t(lang, StringKey::DiagExportFailed).to_owned()
                };
                shell.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
            });
        })
        .detach();
    }
}
