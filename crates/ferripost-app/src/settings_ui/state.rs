//! The settings state: all values the Settings view edits, plus the shared
//! enums and the 2-step disconnect confirmation state machine.
//!
//! Editable settings state for the current view.

use ferripost_core::{AiPolicy, KeyLookup, Language, ORG_CONFIG, policy_locked};

use crate::chrome::ai_status::AiHealth;
use crate::theme::{Mode, Palette, Theme};
use crate::views::DraftBlock;

/// The color mode choice (`ColorMode`): light, dark, or follow the system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColorMode {
    Light,
    Dark,
    System,
}

/// The text size choice (`TextSize`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextSize {
    Default,
    Large,
    Larger,
}

impl TextSize {
    pub const ALL: [Self; 3] = [Self::Default, Self::Large, Self::Larger];
}

/// The list density choice (`Density`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Density {
    Comfortable,
    Compact,
}

impl Density {
    pub const ALL: [Self; 2] = [Self::Comfortable, Self::Compact];
}

/// Where Ferris runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FerrisMode {
    Off,
    Local,
    Cloud,
}

/// One connected account on the Accounts page.
#[derive(Clone, Debug)]
pub struct AccountEntry {
    pub id: u64,
    pub name: String,
    pub email: String,
    pub color: u32,
    pub sync_state: SyncState,
    /// Why the sync fails.
    pub error: Option<String>,
    pub message_count: u64,
    pub signature: String,
    pub sync_days: Option<u32>,
    pub oauth: bool,
    /// The name beside the address of the account.
    pub sender_name: String,
    /// More addresses it writes from.
    pub senders: Vec<ferripost_db::repos::SenderAddress>,
    /// The account whose sign-in opens this shared mailbox.
    pub login: Option<String>,
    pub shared_offer: SharedOffer,
    /// Addresses of the shared mailboxes that its sign-in opens.
    pub opens: Vec<String>,
    pub away: AwayOffer,
    /// First and last day of the out-of-office reply that was on last.
    pub away_days: Option<(chrono::NaiveDate, chrono::NaiveDate)>,
}

/// Where the out-of-office reply of an account is set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AwayOffer {
    /// A shared mailbox has none of its own.
    #[default]
    None,
    /// On the mail server.
    Server,
    /// Only on the website of the provider. This page explains how.
    Website(&'static str),
}

/// How the shared mailboxes of an account can be found.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SharedOffer {
    /// The provider has none, or it is one itself.
    #[default]
    None,
    /// The server lists them.
    Search,
    /// Only their address opens them.
    ByAddress,
}

/// The sync state pill of an account (`syncState`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncState {
    Synced,
    Syncing,
    Failed,
    NeedsReauth,
}

/// The 2-step armed disconnect confirmation: only `Arm` arms; every other event disarms,
/// regardless of the previous state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfirmEvent {
    Arm,
    Esc,
    Blur,
    Timeout,
    Keep,
    Confirm,
}

/// The armed state after an event: `true` only for [`ConfirmEvent::Arm`].
pub fn confirm_after(event: ConfirmEvent) -> bool {
    event == ConfirmEvent::Arm
}

/// All settings values the view edits. Local to the view until the shell
/// wires real services; every field mirrors a renderer setting key.
pub struct SettingsState {
    pub language: Language,
    pub open_select: Option<gpui::SharedString>,
    pub theme: Theme,
    pub color_mode: ColorMode,
    pub system_mode: Mode,
    pub text_size: TextSize,
    pub density: Density,
    pub expert: bool,
    pub single_keys: bool,
    /// `None` if this copy of the app can't be the default.
    pub is_default_mail_app: Option<bool>,
    pub auto_update: bool,
    pub update_checking: bool,
    pub update_status: Option<String>,
    pub show_folders: bool,
    pub auto_junk: bool,
    pub ferris_mode: FerrisMode,
    pub ferris_testing: bool,
    pub ferris_health: Option<AiHealth>,
    /// Why the writing model can't be used.
    pub ferris_block: Option<DraftBlock>,
    pub local_only: bool,
    pub block_images: bool,
    pub verified_only: bool,
    pub strip_tracking: bool,
    pub hide_notify: bool,
    pub app_lock: bool,
    pub app_lock_minutes: u32,
    pub app_lock_biometrics: bool,
    pub app_lock_has_password: bool,
    pub app_lock_form_open: bool,
    pub app_lock_error: Option<String>,
    pub zdr_only: bool,
    pub local_thinking: bool,
    pub tasks_auto: bool,
    pub followups: bool,
    pub followup_days: u32,
    pub draft_calendar: bool,
    pub guest_updates: String,
    pub jitsi_server: String,
    pub meeting_rooms: Vec<ferripost_core::MeetingRoom>,
    pub openrouter_has_key: bool,
    pub openrouter_editing: bool,
    pub smime_sign: bool,
    pub pgp_encrypt_default: bool,
    pub pgp_autocrypt: bool,
    pub pgp_post_quantum: bool,
    pub pgp_key_lookup: KeyLookup,
    /// Whether AI may read encrypted mail.
    pub pgp_ai_policy: AiPolicy,
    pub error_count: usize,
    pub accounts: Vec<AccountEntry>,
    /// Per-account armed disconnect state (account id → armed).
    pub disconnect_armed: Vec<(u64, bool)>,
    /// Per-account expanded signature editor.
    pub signature_editing: Vec<(u64, bool)>,
    /// The row id to flash after a search jump (`settingsFocus`).
    pub focused_setting: String,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsState {
    /// The initial state: Ferripost theme, system mode, English (or the org
    /// default language), expert off, no accounts until the host supplies them.
    pub fn new() -> Self {
        let language = match ORG_CONFIG.defaults.as_ref().and_then(|d| d.language) {
            Some(ferripost_core::LanguageDefault::De) => Language::De,
            _ => Language::En,
        };
        Self {
            language,
            open_select: None,
            theme: Theme::Ferripost,
            color_mode: ColorMode::System,
            system_mode: Mode::Light,
            text_size: TextSize::Default,
            density: Density::Comfortable,
            expert: false,
            single_keys: true,
            auto_update: false,
            update_checking: false,
            update_status: None,
            is_default_mail_app: None,
            show_folders: false,
            auto_junk: false,
            ferris_mode: FerrisMode::Local,
            ferris_testing: false,
            ferris_health: None,
            ferris_block: None,
            local_only: false,
            block_images: true,
            verified_only: true,
            strip_tracking: true,
            hide_notify: true,
            app_lock: false,
            app_lock_minutes: 5,
            app_lock_biometrics: false,
            app_lock_has_password: false,
            app_lock_form_open: false,
            app_lock_error: None,
            zdr_only: true,
            local_thinking: false,
            tasks_auto: true,
            followups: true,
            followup_days: 3,
            draft_calendar: true,
            guest_updates: "ask".to_owned(),
            jitsi_server: String::new(),
            meeting_rooms: Vec::new(),
            openrouter_has_key: false,
            openrouter_editing: false,
            smime_sign: false,
            pgp_encrypt_default: false,
            pgp_autocrypt: true,
            pgp_post_quantum: true,
            pgp_key_lookup: KeyLookup::WkdAndKeyserver,
            pgp_ai_policy: AiPolicy::Local,
            error_count: 0,
            accounts: Vec::new(),
            disconnect_armed: Vec::new(),
            signature_editing: Vec::new(),
            focused_setting: String::new(),
        }
    }

    /// The resolved light/dark mode for the current color mode. `System`
    /// resolves to light in the headless test platform.
    pub fn resolved_mode(&self) -> Mode {
        match self.color_mode {
            ColorMode::Light => Mode::Light,
            ColorMode::Dark => Mode::Dark,
            ColorMode::System => self.system_mode,
        }
    }

    /// The current palette.
    pub fn palette(&self) -> &'static Palette {
        self.theme.palette(self.resolved_mode())
    }

    /// Whether an org policy locks the setting row with this renderer key.
    pub fn is_locked(&self, key: &str) -> bool {
        policy_locked(key)
    }

    /// Whether the disconnect button of account `id` is armed.
    pub fn is_disconnect_armed(&self, id: u64) -> bool {
        self.disconnect_armed
            .iter()
            .any(|(aid, armed)| *aid == id && *armed)
    }

    /// Apply a confirm event to the disconnect state of account `id`.
    pub fn disconnect_event(&mut self, id: u64, event: ConfirmEvent) {
        let armed = confirm_after(event);
        match self.disconnect_armed.iter_mut().find(|(aid, _)| *aid == id) {
            Some((_, slot)) => *slot = armed,
            None => self.disconnect_armed.push((id, armed)),
        }
    }

    /// Whether the signature editor of account `id` is expanded.
    pub fn is_signature_editing(&self, id: u64) -> bool {
        self.signature_editing
            .iter()
            .any(|(aid, editing)| *aid == id && *editing)
    }

    pub fn toggle_signature_editing(&mut self, id: u64) {
        let next = !self.is_signature_editing(id);
        match self
            .signature_editing
            .iter_mut()
            .find(|(aid, _)| *aid == id)
        {
            Some((_, slot)) => *slot = next,
            None => self.signature_editing.push((id, next)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_after_arms_only_on_arm() {
        // The 2-step disconnect state machine: only 'arm' arms; Esc, blur,
        // timeout, keep and confirm all disarm regardless of prior state.
        assert!(confirm_after(ConfirmEvent::Arm));
        for event in [
            ConfirmEvent::Esc,
            ConfirmEvent::Blur,
            ConfirmEvent::Timeout,
            ConfirmEvent::Keep,
            ConfirmEvent::Confirm,
        ] {
            assert!(!confirm_after(event), "{event:?} must disarm");
        }
    }

    #[test]
    fn disconnect_state_machine_two_step() {
        let mut state = SettingsState::new();
        let id = 1;
        // First click arms.
        state.disconnect_event(id, ConfirmEvent::Arm);
        assert!(state.is_disconnect_armed(id));
        // Confirm disarms (and would remove the account).
        state.disconnect_event(id, ConfirmEvent::Confirm);
        assert!(!state.is_disconnect_armed(id));
        // Re-arm, then Esc disarms.
        state.disconnect_event(id, ConfirmEvent::Arm);
        assert!(state.is_disconnect_armed(id));
        state.disconnect_event(id, ConfirmEvent::Esc);
        assert!(!state.is_disconnect_armed(id));
        // Re-arm, then timeout disarms (the 5 s window expires).
        state.disconnect_event(id, ConfirmEvent::Arm);
        state.disconnect_event(id, ConfirmEvent::Timeout);
        assert!(!state.is_disconnect_armed(id));
        // Re-arm, then Keep disarms.
        state.disconnect_event(id, ConfirmEvent::Arm);
        state.disconnect_event(id, ConfirmEvent::Keep);
        assert!(!state.is_disconnect_armed(id));
        // Blur disarms too.
        state.disconnect_event(id, ConfirmEvent::Arm);
        state.disconnect_event(id, ConfirmEvent::Blur);
        assert!(!state.is_disconnect_armed(id));
        // Arming one account does not arm another.
        state.disconnect_event(1, ConfirmEvent::Arm);
        assert!(state.is_disconnect_armed(1));
        assert!(!state.is_disconnect_armed(2));
    }

    #[test]
    fn org_policy_locks_managed_rows() {
        // The default org config locks nothing.
        let state = SettingsState::new();
        assert!(!state.is_locked("pgp.encryptDefault"));
        assert!(!state.is_locked("pgp.autocrypt"));
        // A locking org config identifies managed keys.
        let config = ferripost_core::OrgConfig::parse(
            r#"{"encryption":{"enforce":true,"encryptByDefault":true,"autocrypt":false}}"#,
        )
        .expect("valid policy");
        assert!(
            config
                .encryption
                .manages(ferripost_core::SettingsKey::EncryptDefault)
        );
        assert!(
            config
                .encryption
                .manages(ferripost_core::SettingsKey::Autocrypt)
        );
        assert!(
            !config
                .encryption
                .manages(ferripost_core::SettingsKey::PostQuantum)
        );
    }

    #[test]
    fn resolved_mode_follows_color_mode() {
        let mut state = SettingsState::new();
        state.color_mode = ColorMode::Light;
        assert_eq!(state.resolved_mode(), Mode::Light);
        state.color_mode = ColorMode::Dark;
        assert_eq!(state.resolved_mode(), Mode::Dark);
        state.color_mode = ColorMode::System;
        assert_eq!(state.resolved_mode(), Mode::Light);
    }
}
