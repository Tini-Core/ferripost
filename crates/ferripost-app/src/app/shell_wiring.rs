//! Shell event-bus and search wiring (split from `shell.rs` to keep it
//! under the 900-line limit): the live event subscription with lag reload
//! (P1-11), settings reload with registry kill switches (P2 #17), the
//! update banner (P1-10) and the live search observation (P1-17).

use ferripost_core::{AiPolicy, AppEvent};
use gpui::Context;

use crate::keyboard::Overlay;
use crate::shell::Shell;

const RELEASE_PAGE: &str = "https://github.com/Tini-Core/ferripost/releases/latest";

impl Shell {
    /// Live event-bus subscription: background-stage changes refresh the
    /// mailbox, calendar and account list. The task is stored on the shell,
    /// so dropping the entity stops it cleanly.
    ///
    /// P1-11: on `RecvError::Lagged` the shell reloads from the authoritative
    /// DB (dropped `FolderChanged`/`MessageChanged` events must not leave the
    /// mailbox stale). `SettingsChanged` refreshes the settings view and the
    /// profile registry's kill switches (P2 #17); `UpdateAvailable` surfaces
    /// the update banner (P1-10).
    pub(crate) fn connect_events(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(&self.update_banner, |_, _, event, cx| {
            if let crate::views::UpdateNoticeEvent::OpenDownload { url } = event
                && url == RELEASE_PAGE
            {
                cx.open_url(RELEASE_PAGE);
            }
        })
        .detach();
        let mut events = self.services.events().subscribe();
        self.event_task = Some(cx.spawn(async move |shell, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // P1-11: reload from the authoritative DB on lag.
                        let _ = shell.update(cx, |shell, cx| {
                            super::accounts::reload_accounts(shell, cx);
                            shell.load_mailbox(cx);
                            shell.reload_calendars(cx);
                            shell.reload_settings(cx);
                            shell.check_outgoing(cx);
                            shell.resume_overdue_mails(cx);
                            shell.show_storage_notice(cx);
                        });
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                let _ = shell.update(cx, |shell, cx| match event {
                    AppEvent::CalendarsSyncing => shell
                        .calendar_sidebar
                        .update(cx, |sidebar, cx| sidebar.set_syncing(true, cx)),
                    AppEvent::CalendarsRefreshed => {
                        shell
                            .calendar_sidebar
                            .update(cx, |sidebar, cx| sidebar.set_syncing(false, cx));
                        shell.reload_calendars(cx);
                        shell.refresh_mail_cards(cx);
                        shell.report_dropped_changes(cx);
                    }
                    AppEvent::TasksSynced { kept_aside } => {
                        shell.load_tasks(cx);
                        shell.report_kept_aside(&kept_aside, cx);
                    }
                    AppEvent::CalendarChanged(_) => {
                        shell.load_calendar(cx);
                        shell.refresh_mail_cards(cx);
                    }
                    AppEvent::AccountChanged(_) => {
                        super::accounts::reload_accounts(shell, cx);
                        shell.load_mailbox(cx);
                        shell.refresh_sidebar_folders(cx);
                        shell.load_waiting(cx);
                        shell.load_tasks(cx);
                    }
                    AppEvent::FolderChanged(_) | AppEvent::MessageChanged(_) => {
                        if shell.shows_onboarding() {
                            // Step 2 counts the mails while they arrive.
                            super::accounts::reload_accounts(shell, cx);
                        }
                        shell.load_mailbox(cx);
                        shell.refresh_sidebar_folders(cx);
                        shell.load_waiting(cx);
                        shell.load_tasks(cx);
                    }
                    AppEvent::SyncStateChanged(_) => {
                        shell.show_sync_states(cx);
                        shell.report_dropped_changes(cx);
                    }
                    AppEvent::AnnotationsChanged => {
                        shell.load_mailbox(cx);
                        shell.load_waiting(cx);
                        shell.load_tasks(cx);
                    }
                    AppEvent::TaskScanChanged => shell.show_task_scan(cx),
                    AppEvent::MailFinished {
                        outbox_id,
                        outcome,
                        invitation,
                        refused,
                    } => {
                        shell.mail_finished(outbox_id, outcome, invitation, cx);
                        shell.report_refused(&refused, cx);
                    }
                    AppEvent::MailOverdue => shell.resume_overdue_mails(cx),
                    AppEvent::StorageDamaged => shell.show_storage_notice(cx),
                    AppEvent::OpenEvent {
                        object_id,
                        recurrence_id,
                        join,
                    } => shell.open_reminded_event(object_id, recurrence_id.as_deref(), join, cx),
                    AppEvent::OpenThread(key) => {
                        cx.activate(true);
                        shell.jump_to_thread(&key, cx);
                    }
                    AppEvent::SettingsChanged(_) => shell.reload_settings(cx),
                    AppEvent::SearchIndexChanged => shell.show_search_index(cx),
                    AppEvent::UpdateAvailable(version) => {
                        shell.show_update_banner(&version, cx);
                    }
                    _ => {}
                });
            }
        }));
    }

    fn show_sync_states(&mut self, cx: &mut Context<Self>) {
        if self.shows_onboarding() {
            super::accounts::reload_accounts(self, cx);
            return;
        }
        let language = self.state.read(cx).language;
        let services = self.services.clone();
        self.settings.update(cx, |settings, cx| {
            for account in &mut settings.state.accounts {
                let Ok(id) = i64::try_from(account.id) else {
                    continue;
                };
                (account.sync_state, account.error) = services.mail_sync.shown(id, language);
            }
            cx.notify();
        });
    }

    /// Reloads the settings view state from the DB and pushes the kill
    /// switches into the profile registry (P2 #17 — one owner for "setting
    /// changed"). Called on `AppEvent::SettingsChanged` and on broadcast lag.
    pub(crate) fn reload_settings(&mut self, cx: &mut Context<Self>) {
        let services = self.services.clone();
        self.settings.update(cx, |settings, cx| {
            let loaded = services.db().read_err(|conn| {
                if let Some(value) = ferripost_db::repos::get_setting(conn, "privacy.localOnly")? {
                    settings.state.local_only = value != "0";
                }
                if let Some(value) = ferripost_db::repos::get_setting(conn, "pgp.aiPolicy")? {
                    settings.state.pgp_ai_policy = match value.as_str() {
                        "all" => 2,
                        "local" => 1,
                        _ => 0,
                    };
                }
                Ok::<_, ferripost_db::DbError>(())
            });
            if loaded.is_err() {
                settings.state.local_only = true;
                settings.state.pgp_ai_policy = 0;
            }
            if let Some(registry) = &settings.registry {
                registry.set_local_only(settings.state.local_only);
                registry.set_ai_policy(match settings.state.pgp_ai_policy {
                    2 => AiPolicy::All,
                    1 => AiPolicy::Local,
                    _ => AiPolicy::Off,
                });
            }
            cx.notify();
        });
    }

    /// Surfaces an available update in the banner (P1-10).
    pub(crate) fn show_update_banner(&mut self, version: &str, cx: &mut Context<Self>) {
        self.update_banner.update(cx, |banner, cx| {
            banner.push_available(version, RELEASE_PAGE, cx);
        });
        cx.notify();
    }

    /// Live search wiring (P1-17): observes the palette and Ferris view query
    /// text and runs the hybrid search on change. The last-query guard
    /// prevents feedback loops (run_search updates hits, not the query).
    pub(crate) fn connect_search(&mut self, cx: &mut Context<Self>) {
        self.connect_palette(cx);
        let mut searching = false;
        cx.observe(&self.state, move |shell, state, cx| {
            let state = state.read(cx);
            let before = searching;
            searching = state.overlay == Some(Overlay::Palette)
                || state.view == crate::shell::ShellView::Ferris;
            if searching && !before {
                shell.services.search_index.model().warm_up();
                let engine = shell.services.search_engine().clone();
                let warm_up = async move { engine.warm_up() };
                cx.background_executor().spawn(warm_up).detach();
            }
        })
        .detach();
        let mut last_palette = String::new();
        let mut last_ferris = String::new();
        cx.observe(&self.palette, move |shell, palette, cx| {
            let query = palette.read(cx).query.clone();
            if query != last_palette {
                last_palette = query.clone();
                shell.run_search(query, cx);
            }
        })
        .detach();
        cx.observe(&self.ferris_view, move |shell, view, cx| {
            let query = view.read(cx).query().to_owned();
            if query != last_ferris {
                last_ferris = query.clone();
                shell.run_search(query, cx);
            }
        })
        .detach();
    }
}
