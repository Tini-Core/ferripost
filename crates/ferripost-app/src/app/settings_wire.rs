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
use crate::shell::Shell;

use super::background::updates::{UpdateCheckOutcome, check_updates_now};

impl Shell {
    /// Subscribes to `SettingsAction` and hydrates all live Settings panels.
    pub(crate) fn connect_settings_actions(&mut self, cx: &mut Context<Self>) {
        self.hydrate_settings_panels(cx);
        self.load_templates(cx);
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
            SettingsAction::Diagnostics(action) => self.handle_diagnostics_action(action, cx),
            SettingsAction::BecomeDefaultMailApp => self.become_default_mail_app(cx),
            SettingsAction::ResetPaneWidths => {
                self.reset_pane_widths(cx);
            }
            SettingsAction::ShowHelp => self.show_overlay(Some(Overlay::Help), cx),
            SettingsAction::ReportProblem => {
                self.report_problem.update(cx, |dialog, cx| dialog.open(cx));
            }
            SettingsAction::Account(action) => self.handle_account_action(action, cx),
            SettingsAction::Style(action) => self.handle_style_action(action, cx),
            SettingsAction::Ai(action) => self.handle_ai_action(action, cx),
            SettingsAction::Rule(action) => self.handle_rule_action(action, cx),
            SettingsAction::Template(action) => self.handle_template_action(action, cx),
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
}
