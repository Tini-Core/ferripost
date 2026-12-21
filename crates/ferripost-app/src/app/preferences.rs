//! Keep the workspace, settings controls and durable preferences in sync.
use crate::settings_ui::{AccountEntry, ColorMode, SettingsState, SyncState};
use crate::shell::{Shell, ShellView};
use crate::theme::Theme;
use ferripost_core::{AiPolicy, AppError, KeyLookup, ORG_CONFIG, SettingsValue};
use ferripost_db::repos::{self, CredentialType};
use ferripost_security::{LockChanges, Reauth};
use gpui::Context;
use rusqlite::OptionalExtension;
use std::sync::{Arc, atomic::AtomicBool};
use zeroize::Zeroizing;

const THEMES: [(&str, Theme); 5] = [
    ("ferripost", Theme::Ferripost),
    ("paper", Theme::Paper),
    ("nord", Theme::Nord),
    ("catppuccin", Theme::Catppuccin),
    ("contrast", Theme::Contrast),
];
const MODES: [(&str, ColorMode); 3] = [
    ("system", ColorMode::System),
    ("light", ColorMode::Light),
    ("dark", ColorMode::Dark),
];
const TEXT_SIZES: [(&str, crate::settings_ui::TextSize); 3] = [
    ("default", crate::settings_ui::TextSize::Default),
    ("large", crate::settings_ui::TextSize::Large),
    ("larger", crate::settings_ui::TextSize::Larger),
];
const DENSITIES: [(&str, crate::settings_ui::Density); 2] = [
    ("comfortable", crate::settings_ui::Density::Comfortable),
    ("compact", crate::settings_ui::Density::Compact),
];

fn bool_str(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

fn preferences(s: &SettingsState) -> Vec<(&'static str, String)> {
    let mut values: Vec<(&'static str, String)> = vec![
        ("updates.autoCheck", bool_str(s.auto_update).to_owned()),
        ("keyboard.singleKeys", bool_str(s.single_keys).to_owned()),
        (
            "ui.colorTheme",
            THEMES
                .iter()
                .find(|(_, v)| *v == s.theme)
                .map_or("ferripost", |v| v.0)
                .to_owned(),
        ),
        (
            "ui.colorMode",
            MODES
                .iter()
                .find(|(_, v)| *v == s.color_mode)
                .map_or("system", |v| v.0)
                .to_owned(),
        ),
        (
            "ui.textSize",
            TEXT_SIZES
                .iter()
                .find(|(_, v)| *v == s.text_size)
                .map_or("default", |v| v.0)
                .to_owned(),
        ),
        (
            "ui.density",
            DENSITIES
                .iter()
                .find(|(_, v)| *v == s.density)
                .map_or("comfortable", |v| v.0)
                .to_owned(),
        ),
        ("ui.expertSettings", bool_str(s.expert).to_owned()),
        ("mail.showFolders", bool_str(s.show_folders).to_owned()),
        ("security.autoJunk", bool_str(s.auto_junk).to_owned()),
        (
            "ai.enabled",
            bool_str(s.ferris_mode != crate::settings_ui::FerrisMode::Off).to_owned(),
        ),
        ("tasks.autoCreate", bool_str(s.tasks_auto).to_owned()),
        ("followup.enabled", bool_str(s.followups).to_owned()),
        ("ai.draftUseCalendar", bool_str(s.draft_calendar).to_owned()),
        ("ai.zdrOnly", bool_str(s.zdr_only).to_owned()),
        (
            "ai.localThinking",
            if s.local_thinking { "writing" } else { "off" }.to_owned(),
        ),
        // `mail.remoteImagesDefault` is the "load remote images" switch —
        // the inverse of the state's block_images flag.
        (
            "mail.remoteImagesDefault",
            bool_str(!s.block_images).to_owned(),
        ),
        (
            "mail.remoteImagesVerifiedOnly",
            bool_str(s.verified_only).to_owned(),
        ),
        (
            "privacy.stripLinkTracking",
            bool_str(s.strip_tracking).to_owned(),
        ),
        (
            "notifications.hideContent",
            bool_str(s.hide_notify).to_owned(),
        ),
        ("smime.sign", bool_str(s.smime_sign).to_owned()),
        ("followup.waitDays", s.followup_days.to_string()),
    ];
    for setting in [
        SettingsValue::Language(Some(s.language)),
        SettingsValue::LocalOnly(s.local_only),
        SettingsValue::Autocrypt(s.pgp_autocrypt),
        SettingsValue::EncryptDefault(s.pgp_encrypt_default),
        SettingsValue::PostQuantum(s.pgp_post_quantum),
        SettingsValue::AiPolicy(match s.pgp_ai_policy {
            2 => AiPolicy::All,
            1 => AiPolicy::Local,
            _ => AiPolicy::Off,
        }),
        SettingsValue::KeyLookup(match s.pgp_key_lookup {
            2 => KeyLookup::WkdAndKeyserver,
            1 => KeyLookup::Wkd,
            _ => KeyLookup::Off,
        }),
    ] {
        if let Some(raw) = super::services::stored_str(setting) {
            values.push((setting.key().as_str(), raw.to_owned()));
        }
    }
    values
}

fn apply(s: &mut SettingsState, key: &str, raw: &str) {
    match key {
        "updates.autoCheck" => s.auto_update = raw == "1",
        "keyboard.singleKeys" => s.single_keys = raw == "1",
        "ui.colorTheme" => {
            if let Some((_, theme)) = THEMES.iter().find(|(k, _)| *k == raw) {
                s.theme = *theme;
            }
        }
        "ui.colorMode" => {
            if let Some((_, mode)) = MODES.iter().find(|(k, _)| *k == raw) {
                s.color_mode = *mode;
            }
        }
        "ui.textSize" => {
            if let Some((_, size)) = TEXT_SIZES.iter().find(|(k, _)| *k == raw) {
                s.text_size = *size;
            }
        }
        "ui.density" => {
            if let Some((_, density)) = DENSITIES.iter().find(|(k, _)| *k == raw) {
                s.density = *density;
            }
        }
        "ui.expertSettings" => s.expert = raw == "1",
        "mail.showFolders" => s.show_folders = raw == "1",
        "security.autoJunk" => s.auto_junk = raw == "1",
        "ai.enabled" => {
            if raw == "0" {
                s.ferris_mode = crate::settings_ui::FerrisMode::Off;
            } else if s.ferris_mode == crate::settings_ui::FerrisMode::Off {
                s.ferris_mode = crate::settings_ui::FerrisMode::Local;
            }
        }
        "tasks.autoCreate" => s.tasks_auto = raw == "1",
        "followup.enabled" => s.followups = raw == "1",
        "followup.waitDays" => {
            if let Ok(days) = raw.parse::<u32>()
                && (1..=90).contains(&days)
            {
                s.followup_days = days;
            }
        }
        "ai.draftUseCalendar" => s.draft_calendar = raw == "1",
        "ai.zdrOnly" => s.zdr_only = raw == "1",
        "ai.localThinking" => s.local_thinking = raw == "writing",
        "mail.remoteImagesDefault" => s.block_images = raw != "1",
        "mail.remoteImagesVerifiedOnly" => s.verified_only = raw == "1",
        "privacy.stripLinkTracking" => s.strip_tracking = raw == "1",
        "notifications.hideContent" => s.hide_notify = raw == "1",
        "smime.sign" => s.smime_sign = raw == "1",
        "ui.language" => {
            s.language = if raw == "de" {
                ferripost_core::Language::De
            } else {
                ferripost_core::Language::En
            }
        }
        "privacy.localOnly" => s.local_only = raw != "0",
        "pgp.autocrypt" => s.pgp_autocrypt = raw == "1",
        "pgp.encryptDefault" => s.pgp_encrypt_default = raw == "1",
        "pgp.postQuantum" => s.pgp_post_quantum = raw == "1",
        "pgp.aiPolicy" => {
            s.pgp_ai_policy = match raw {
                "all" => 2,
                "local" => 1,
                _ => 0,
            }
        }
        "pgp.keyLookup" => {
            s.pgp_key_lookup = match raw {
                "wkd+keyserver" => 2,
                "wkd" => 1,
                _ => 0,
            }
        }
        _ => {}
    }
}

impl Shell {
    pub(crate) fn connect_preferences(&mut self, cx: &mut Context<Self>) {
        let mode = self.state.read(cx).mode;
        let mut previous = self.settings.update(cx, |view, _| {
            let state = &mut view.state;
            state.system_mode = mode;
            {
                let services = &self.services;
                let lock = services.lock_manager();
                state.app_lock = lock.is_enabled();
                state.app_lock_minutes = lock.idle_minutes();
                let counts = services
                    .db()
                    .read(|conn| {
                        repos::message_counts_by_account(conn)
                            .map_err(ferripost_db::DbError::into_rusqlite)
                    })
                    .unwrap_or_default();
                state.accounts = self
                    .accounts
                    .iter()
                    .enumerate()
                    .map(|(index, a)| AccountEntry {
                        id: a.id.unsigned_abs(),
                        name: a.account_name.clone(),
                        email: a.email.clone(),
                        color: crate::calendar_ui::calendar_color(a.color.as_deref(), index),
                        sync_state: SyncState::Synced,
                        message_count: counts.get(&a.id).copied().unwrap_or(0),
                        signature: a.signature.clone().unwrap_or_default(),
                        sync_days: a.sync_days.and_then(|days| days.try_into().ok()),
                        oauth: matches!(
                            a.credential_type,
                            CredentialType::OauthGoogle | CredentialType::OauthMs
                        ),
                    })
                    .collect();
                let loaded = services.db().read_err(|conn| {
                    for (key, _) in preferences(state) {
                        if let Some(value) = repos::get_setting(conn, key)? {
                            apply(state, key, &value);
                        }
                    }
                    Ok::<_, ferripost_db::DbError>(())
                });
                if loaded.is_err() {
                    state.local_only = true;
                    state.pgp_ai_policy = 0;
                    state.pgp_key_lookup = 0;
                }
                view.registry = Some(Arc::new(
                    ferripost_ai::providers::registry::ProfileRegistry::new(
                        services.db().clone(),
                        services.vault().clone(),
                        Arc::new(AtomicBool::new(state.local_only)),
                    ),
                ));
            }
            for preset in ORG_CONFIG.encryption.presets() {
                if ORG_CONFIG.encryption.manages(preset.key())
                    && let Some(raw) = super::services::stored_str(preset)
                {
                    apply(state, preset.key().as_str(), raw);
                }
            }
            preferences(state)
        });
        self.apply_preferences(cx);
        cx.observe(&self.settings, move |shell, view, cx| {
            let next = preferences(&view.read(cx).state);
            if previous == next {
                return;
            }
            {
                let services = &shell.services;
                let result = services.db().write(|tx| {
                    for (key, raw) in &next {
                        if !previous.iter().any(|(k, v)| k == key && v == raw) {
                            // Validate general settings through the allowlist. The shell writes protected
                            // settings such as `privacy.localOnly` directly.
                            if ferripost_core::is_writable(key) {
                                ferripost_core::check_set(key, raw)
                                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                            }
                            repos::set_setting(tx, key, raw)
                                .map_err(|_| rusqlite::Error::InvalidQuery)?;
                        }
                    }
                    Ok(())
                });
                if result.is_err() {
                    view.update(cx, |view, cx| {
                        for (key, raw) in &previous {
                            apply(&mut view.state, key, raw);
                        }
                        cx.notify();
                    });
                    shell.read_failed(cx);
                    return;
                }
            }
            previous = next;
            shell.apply_preferences(cx);
        })
        .detach();
        cx.subscribe(
            &self.settings,
            |shell, _, event: &crate::settings_ui::ConfigureLock, cx| {
                let _ = shell.configure_app_lock(
                    event.enabled,
                    event.password.clone(),
                    event.current_password.clone(),
                    event.minutes,
                    cx,
                );
            },
        )
        .detach();
        cx.subscribe(
            &self.settings,
            |shell, _, event: &crate::settings_ui::DisconnectAccount, cx| {
                shell.disconnect_account(event.0, cx);
            },
        )
        .detach();
        self.connect_settings_actions(cx);
    }

    fn apply_preferences(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.read(cx);
        let s = &settings.state;
        let (theme, mode, language, single) =
            (s.theme, s.resolved_mode(), s.language, s.single_keys);
        let text_scale = match s.text_size {
            crate::settings_ui::TextSize::Default => 1.,
            crate::settings_ui::TextSize::Large => 1.12,
            crate::settings_ui::TextSize::Larger => 1.25,
        };
        let density = match s.density {
            crate::settings_ui::Density::Comfortable => {
                crate::lists::mail_row::Density::Comfortable
            }
            crate::settings_ui::Density::Compact => crate::lists::mail_row::Density::Compact,
        };
        if let Some(registry) = &settings.registry {
            registry.set_local_only(s.local_only);
            registry.set_ai_policy(match s.pgp_ai_policy {
                2 => AiPolicy::All,
                1 => AiPolicy::Local,
                _ => AiPolicy::Off,
            });
        }
        self.sidebar.update(cx, |v, cx| {
            v.single_keys = single;
            cx.notify()
        });
        self.help.update(cx, |v, cx| {
            v.single_keys = single;
            cx.notify()
        });
        self.inbox_list.update(cx, |v, cx| {
            v.single_keys = single;
            v.density = density;
            cx.notify()
        });
        self.change(cx, |s| {
            s.theme = theme;
            s.mode = mode;
            s.language = language;
            s.text_scale = text_scale;
        });
        self.refresh_envs(cx);
        // Ferris's question row readiness follows the live provider state.
        self.push_ferris_status(cx);
    }

    pub(crate) fn shortcuts_active(&self, cx: &gpui::App) -> bool {
        !self.shows_onboarding()
            && !self.overlay_active(cx)
            && matches!(
                self.view(cx),
                ShellView::Inbox | ShellView::Waiting | ShellView::Tasks | ShellView::Calendar
            )
    }

    pub(crate) fn navigate(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        if !self.shortcuts_active(cx)
            || stroke.modifiers.modified()
            || !crate::keyboard::key_allowed(&stroke.key, self.inbox_list.read(cx).single_keys)
        {
            return;
        }
        match self.view(cx) {
            ShellView::Calendar => self.calendar_key(&stroke.key, cx),
            ShellView::Waiting => {
                let ids: Vec<String> = self
                    .waiting_list
                    .read(cx)
                    .rows
                    .iter()
                    .map(|r| r.message_id.clone())
                    .collect();
                let current = self.waiting_list.read(cx).selected_id.clone();
                match stroke.key.as_str() {
                    "j" | "down" => {
                        if let Some(next) = adjacent_id(&ids, current.as_deref(), 1) {
                            self.open_waiting_item(&next, cx);
                        }
                    }
                    "k" | "up" => {
                        if let Some(prev) = adjacent_id(&ids, current.as_deref(), -1) {
                            self.open_waiting_item(&prev, cx);
                        }
                    }
                    "d" => {
                        if let Some(id) = current.and_then(|s| s.parse::<i64>().ok()) {
                            self.stop_waiting_followup(id, cx);
                        }
                    }
                    _ => {}
                }
            }
            ShellView::Tasks => {
                let visible: Vec<(u64, bool, Option<String>)> = {
                    let list = self.tasks_list.read(cx);
                    list.visible_rows()
                        .into_iter()
                        .map(|r| (r.id, r.done, None))
                        .collect()
                };
                let ids: Vec<u64> = visible.iter().map(|(id, _, _)| *id).collect();
                let current = self.tasks_list.read(cx).selected_id;
                match stroke.key.as_str() {
                    "j" | "down" => {
                        if let Some(next) = adjacent_u64(&ids, current, 1) {
                            self.open_task_item(next as i64, cx);
                        }
                    }
                    "k" | "up" => {
                        if let Some(prev) = adjacent_u64(&ids, current, -1) {
                            self.open_task_item(prev as i64, cx);
                        }
                    }
                    "space" | " " => {
                        if let Some((id, done, _)) =
                            visible.iter().find(|(id, _, _)| Some(*id) == current)
                        {
                            self.set_task_done(*id as i64, !*done, cx);
                        }
                    }
                    "o" => {
                        if let Some(id) = current {
                            let tk = self.services.db().read(|conn| {
                                conn.query_row(
                                    "SELECT m.thread_key FROM tasks t
                                     JOIN messages m ON m.id = t.source_id
                                     WHERE t.id = ?1",
                                    [id as i64],
                                    |r| r.get::<_, String>(0),
                                )
                                .optional()
                            });
                            if let Ok(Some(thread_key)) = tk {
                                self.jump_to_thread(&thread_key, cx);
                            }
                        }
                    }
                    _ => {}
                }
            }
            ShellView::Inbox => {
                // Message actions on the selected thread (P1-17 wiring):
                // u = toggle read, s = toggle flagged, e = archive, # = delete,
                // r/a/f = reply/all/forward, n = Ask Ferris, 0-9 = account filter.
                let selected = self.inbox_list.read(cx).selected_key.clone();
                match stroke.key.as_str() {
                    "j" | "down" => {
                        self.inbox_list
                            .update(cx, |list, cx| list.move_selection(1, cx));
                    }
                    "k" | "up" => {
                        self.inbox_list
                            .update(cx, |list, cx| list.move_selection(-1, cx));
                    }
                    "z" => self.undo_send(cx),
                    "u" => {
                        if let Some(key) = selected {
                            self.toggle_read(&key, cx);
                        }
                    }
                    "s" => {
                        if let Some(key) = selected {
                            self.toggle_flagged(&key, cx);
                        }
                    }
                    "e" => {
                        if let Some(key) = selected {
                            self.archive_thread(&key, cx);
                        }
                    }
                    "#" | "backspace" | "delete" => {
                        if let Some(key) = selected {
                            self.delete_thread(&key, cx);
                        }
                    }
                    "r" => self.open_inline_reply(crate::composer::ReplyMode::Reply, cx),
                    "a" => self.open_inline_reply(crate::composer::ReplyMode::ReplyAll, cx),
                    "f" => self.compose_from_thread(None, cx),
                    "n" => self.set_view(ShellView::Ferris, cx),
                    "G" => self.load_more_threads(cx),
                    key if key.len() == 1 && key.chars().all(|c| c.is_ascii_digit()) => {
                        let digit = key.as_bytes()[0] - b'0';
                        let next_filter = if digit == 0 {
                            Some(None)
                        } else {
                            self.accounts
                                .get((digit - 1) as usize)
                                .map(|a| Some(a.id.unsigned_abs()))
                        };
                        if let Some(filter) = next_filter {
                            self.active_folder_id = None;
                            self.inbox_list.update(cx, |list, cx| {
                                list.account_filter.filter = filter;
                                list.show_folders = false;
                                list.folder_label = None;
                                cx.notify();
                            });
                            self.load_mailbox(cx);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Applies an app-lock configuration change through the hardened
    /// `AppLockManager` and syncs the Settings UI state from the manager
    /// after the commit. On failure the UI state is reverted and an error
    /// toast is shown — the manager is the single source of truth.
    ///
    /// Called from the Settings privacy page's app-lock controls (wired in
    /// Wave 5D) and exercised by the wiring tests.
    pub(crate) fn configure_app_lock(
        &mut self,
        enabled: bool,
        password: Option<Zeroizing<String>>,
        current_password: Option<Zeroizing<String>>,
        idle_minutes: u32,
        cx: &mut Context<Self>,
    ) -> Result<(), AppError> {
        let lock = self.services.lock_manager().clone();
        // While the lock is enabled (or a password exists), changes require
        // fresh reauthentication; first-time setup needs none.
        let needs_reauth = lock.is_enabled() || lock.has_password();
        let reauth = if needs_reauth {
            match current_password {
                Some(pw) => Some(Reauth::Password(pw)),
                None if lock.biometrics_available() => Some(Reauth::Biometric),
                None => None,
            }
        } else {
            None
        };
        let changes = LockChanges {
            enabled: Some(enabled),
            idle_minutes: Some(idle_minutes),
            new_password: password,
        };
        let result = lock.configure(changes, reauth);
        let lang = self.state.read(cx).language;
        let err_msg = match &result {
            Ok(()) => None,
            Err(AppError::User(u)) => Some(u.localized(lang).to_owned()),
            Err(_) => Some(
                ferripost_core::i18n::t(
                    lang,
                    ferripost_core::i18n::StringKey::AppLockWrongPassword,
                )
                .to_owned(),
            ),
        };
        // Sync the UI from the manager regardless of outcome: on failure the
        // state reverts to what the manager actually holds.
        self.settings.update(cx, |settings, cx| {
            settings.state.app_lock = lock.is_enabled();
            settings.state.app_lock_minutes = lock.idle_minutes();
            settings.state.app_lock_has_password = lock.has_password();
            settings.state.app_lock_biometrics = lock.biometrics_available();
            settings.state.app_lock_error = err_msg;
            cx.notify();
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                self.read_failed(cx);
                Err(error)
            }
        }
    }
}

fn adjacent_index(len: usize, current: Option<usize>, step: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let idx = match current {
        Some(pos) => (pos as isize + step).clamp(0, len as isize - 1) as usize,
        None if step >= 0 => 0,
        None => len - 1,
    };
    Some(idx)
}

fn adjacent_id(ids: &[String], current: Option<&str>, step: isize) -> Option<String> {
    let pos = current.and_then(|c| ids.iter().position(|id| id == c));
    adjacent_index(ids.len(), pos, step).map(|i| ids[i].clone())
}

fn adjacent_u64(ids: &[u64], current: Option<u64>, step: isize) -> Option<u64> {
    let pos = current.and_then(|c| ids.iter().position(|id| *id == c));
    adjacent_index(ids.len(), pos, step).map(|i| ids[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_ui::{Density, FerrisMode, TextSize};

    #[test]
    fn new_settings_roundtrip_through_preferences_and_apply() {
        let mut state = SettingsState::new();
        state.text_size = TextSize::Larger;
        state.density = Density::Compact;
        state.expert = true;
        state.show_folders = false;
        state.auto_junk = true;
        state.ferris_mode = FerrisMode::Off;
        state.tasks_auto = false;
        state.followups = false;
        state.followup_days = 14;
        state.draft_calendar = false;
        state.zdr_only = false;
        state.local_thinking = true;
        state.block_images = false;
        state.verified_only = false;
        state.strip_tracking = false;
        state.hide_notify = false;
        state.smime_sign = true;

        let written = preferences(&state);
        let keys: Vec<&str> = written.iter().map(|(key, _)| *key).collect();
        // Every key the task requires is persisted under its renderer name.
        for expected in [
            "ui.textSize",
            "ui.density",
            "ui.expertSettings",
            "mail.showFolders",
            "security.autoJunk",
            "ai.enabled",
            "tasks.autoCreate",
            "followup.enabled",
            "followup.waitDays",
            "ai.draftUseCalendar",
            "ai.zdrOnly",
            "ai.localThinking",
            "mail.remoteImagesDefault",
            "mail.remoteImagesVerifiedOnly",
            "privacy.stripLinkTracking",
            "notifications.hideContent",
            "smime.sign",
        ] {
            assert!(
                keys.contains(&expected),
                "missing persistence for {expected}"
            );
        }
        // Every renderer-writable key passes the shared allowlist validation.
        for (key, raw) in &written {
            if ferripost_core::is_writable(key) {
                ferripost_core::check_set(key, raw)
                    .unwrap_or_else(|error| panic!("{key}={raw} rejected: {error:?}"));
            }
        }

        // Apply reads every value back into a fresh state.
        let mut restored = SettingsState::new();
        for (key, raw) in &written {
            apply(&mut restored, key, raw);
        }
        assert_eq!(restored.text_size, TextSize::Larger);
        assert_eq!(restored.density, Density::Compact);
        assert!(restored.expert);
        assert!(!restored.show_folders);
        assert!(restored.auto_junk);
        assert_eq!(restored.ferris_mode, FerrisMode::Off);
        assert!(!restored.tasks_auto);
        assert!(!restored.followups);
        assert_eq!(restored.followup_days, 14);
        assert!(!restored.draft_calendar);
        assert!(!restored.zdr_only);
        assert!(restored.local_thinking);
        assert!(!restored.block_images);
        assert!(!restored.verified_only);
        assert!(!restored.strip_tracking);
        assert!(!restored.hide_notify);
        assert!(restored.smime_sign);
    }

    #[test]
    fn ferris_mode_off_persists_ai_enabled_zero_and_back() {
        let mut state = SettingsState::new();
        state.ferris_mode = FerrisMode::Off;
        let written = preferences(&state);
        let raw = written
            .iter()
            .find(|(key, _)| *key == "ai.enabled")
            .map(|(_, raw)| raw.as_str());
        assert_eq!(raw, Some("0"));
        let mut restored = SettingsState::new();
        restored.ferris_mode = FerrisMode::Cloud;
        for (key, raw) in &written {
            apply(&mut restored, key, raw);
        }
        assert_eq!(restored.ferris_mode, FerrisMode::Off);
        // Re-enabling restores a working mode instead of staying off.
        let mut enabled = SettingsState::new();
        enabled.ferris_mode = FerrisMode::Off;
        apply(&mut enabled, "ai.enabled", "1");
        assert_eq!(enabled.ferris_mode, FerrisMode::Local);
    }
}
