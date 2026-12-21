//! Composer encryption toggle.
//!
//! A line that always says whether the email will go out end-to-end encrypted
//! (OpenPGP PQ, OpenPGP, S/MIME, sign only, or unencrypted), with the one
//! action that fits. When the organization requires encryption
//! (`ORG_CONFIG.encryption.require_encryption`) the toggle is locked ON and
//! sending unencrypted is refused.

use std::rc::Rc;

use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{AppError, ORG_CONFIG};
use ferripost_security::mail_security::{
    OutgoingSecuritySummary, RecipientKeyState, SecurityMethod,
};
use gpui::{App, Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;

/// Handler that imports an armored key block (the wiring layer performs the
/// actual `ferripost_security` import; the toggle never touches key material).
pub type AddKeyHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The planned security the composer displays.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlannedSecurity {
    OpenPgpPq,
    OpenPgp,
    Smime,
    SignOnly,
    Unencrypted,
}

/// What the composer shows (port of `EncryptionToggleState`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EncryptionToggleState {
    /// Encrypted; `required`: the organization allows no plain-text sending.
    Encrypted { post_quantum: bool, required: bool },
    /// Possible, but switched off (composer or setting).
    Off,
    /// Automatic mode and someone has no key: goes out unencrypted.
    Plain {
        missing: Vec<String>,
        missing_own_key: bool,
    },
    /// Asked for (or required), but someone has no key: sending is refused.
    Blocked {
        missing: Vec<String>,
        missing_own_key: bool,
        required: bool,
    },
}

/// The recipient key plan the composer shows (native mirror of the
/// `pgp:recipients` IPC output; key resolution itself lives in
/// `ferripost_security::mail_security_plan`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecipientKeyPlan {
    pub possible: bool,
    pub encrypt: bool,
    pub required: bool,
    pub post_quantum: bool,
    pub smime: bool,
    pub sign_only: bool,
    /// Recipients without a key.
    pub missing: Vec<String>,
    pub missing_own_key: bool,
}

impl RecipientKeyPlan {
    /// Builds the composer's plan from the `ferripost_security` non-secret UI
    /// projection — the resolution bridge. Key material never leaves the
    /// security crate; only this summary crosses into the composer, so the
    /// toggle stops showing "Checking encryption…" once a plan is resolved.
    pub fn from_summary(summary: &OutgoingSecuritySummary) -> Self {
        let missing = summary
            .recipients
            .iter()
            .filter(|r| r.state == RecipientKeyState::Missing)
            .map(|r| r.address.clone())
            .collect();
        Self {
            possible: summary.possible,
            encrypt: summary.encrypt,
            required: summary.required,
            // Post-quantum is a subkey detail the non-secret summary does not
            // expose; the composer shows it only when the plan reports it.
            post_quantum: false,
            smime: summary.method == Some(SecurityMethod::Smime),
            sign_only: summary.sign_only_smime,
            missing,
            missing_own_key: summary.missing_own_key,
        }
    }
}

/// Port of `encryptionToggleState`. Only `None` before the first answer: once
/// there are recipients the user always sees whether the mail is encrypted.
pub fn encryption_toggle_state(
    plan: Option<&RecipientKeyPlan>,
    encrypt: Option<bool>,
) -> Option<EncryptionToggleState> {
    let plan = plan?;
    if plan.encrypt {
        return Some(EncryptionToggleState::Encrypted {
            post_quantum: plan.post_quantum,
            required: plan.required,
        });
    }
    if plan.possible {
        return Some(EncryptionToggleState::Off);
    }
    if plan.required {
        return Some(EncryptionToggleState::Blocked {
            missing: plan.missing.clone(),
            missing_own_key: plan.missing_own_key,
            required: true,
        });
    }
    Some(if encrypt == Some(true) {
        EncryptionToggleState::Blocked {
            missing: plan.missing.clone(),
            missing_own_key: plan.missing_own_key,
            required: false,
        }
    } else {
        EncryptionToggleState::Plain {
            missing: plan.missing.clone(),
            missing_own_key: plan.missing_own_key,
        }
    })
}

actions!(ferripost, [EncryptionSwitchOn, EncryptionSwitchOff]);

/// The encryption line of the composer.
pub struct EncryptionToggle {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    plan: Option<RecipientKeyPlan>,
    /// `None` = automatic mode.
    encrypt: Option<bool>,
    /// Organization-enforced encryption: locked ON.
    required: bool,
    /// The inline "Add key" import panel is open.
    add_key_open: bool,
    /// The armored key block being pasted into the import panel.
    armored_input: String,
    /// Handed the armored key block on Import; the wiring layer performs the
    /// actual `ferripost_security` import (the toggle never touches key material).
    on_add_key: Option<AddKeyHandler>,
}

impl EncryptionToggle {
    /// `required` comes from `ORG_CONFIG.encryption.require_encryption` (see
    /// [`EncryptionToggle::organizational_default`]).
    pub fn new(env: ComposerEnv, required: bool, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            plan: None,
            encrypt: None,
            required,
            add_key_open: false,
            armored_input: String::new(),
            on_add_key: None,
        }
    }

    /// Registers the handler that imports an armored key block.
    pub fn on_add_key(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_add_key = Some(Rc::new(f));
        self
    }

    pub fn is_add_key_open(&self) -> bool {
        self.add_key_open
    }

    pub fn armored_input(&self) -> &str {
        &self.armored_input
    }

    pub fn open_add_key(&mut self, cx: &mut Context<Self>) {
        self.add_key_open = true;
        cx.notify();
    }

    pub fn close_add_key(&mut self, cx: &mut Context<Self>) {
        self.add_key_open = false;
        self.armored_input.clear();
        cx.notify();
    }

    pub fn set_armored_input(&mut self, input: &str, cx: &mut Context<Self>) {
        self.armored_input = input.to_owned();
        cx.notify();
    }

    /// Applies one key press to the armored-key input (typing, Backspace,
    /// ⌘V paste). Returns `true` when the key was consumed.
    pub fn handle_armored_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if key.modifiers.platform && key.key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                return false;
            };
            let mut input = self.armored_input.clone();
            input.push_str(&text);
            self.set_armored_input(&input, cx);
            return true;
        }
        if key.modifiers.platform || key.modifiers.control {
            return false;
        }
        if key.key == "escape" {
            self.close_add_key(cx);
            return true;
        }
        let mut input = self.armored_input.clone();
        if !crate::keyboard::edit_line(&mut input, event) {
            return false;
        }
        self.set_armored_input(&input, cx);
        true
    }

    /// The validated armored key block, or `None` when the input is not a
    /// PGP armor block (the panel stays open so nothing is silently dropped).
    pub fn armored_block(&self) -> Option<String> {
        let block = self.armored_input.trim();
        block.contains("BEGIN PGP").then(|| block.to_owned())
    }

    /// Imports the armored key block through the registered callback and
    /// closes the panel. Called from the Import button (which has the
    /// `&mut Window` the callback needs). Returns `false` when the input is
    /// not a valid armor block.
    pub fn submit_add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(block) = self.armored_block() else {
            return false;
        };
        if let Some(callback) = self.on_add_key.clone() {
            callback(&block, window, cx);
        }
        self.close_add_key(cx);
        true
    }

    /// Whether the process-wide organization configuration requires encryption.
    pub fn organizational_default() -> bool {
        ORG_CONFIG.encryption.require_encryption
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn is_locked_on(&self) -> bool {
        self.required
    }

    /// The composer's encryption choice (`None` = automatic).
    pub fn encrypt(&self) -> Option<bool> {
        self.encrypt
    }

    pub fn state(&self) -> Option<EncryptionToggleState> {
        encryption_toggle_state(self.plan.as_ref(), self.encrypt)
    }

    /// Never downgrade a required or explicitly encrypted message while
    /// the recipient plan is missing, stale, or sign-only.
    pub fn blocks_send(&self) -> bool {
        let required = self.required
            || self.encrypt == Some(true)
            || self.plan.as_ref().is_some_and(|p| p.required || p.encrypt);
        required
            && !self.plan.as_ref().is_some_and(|p| {
                p.encrypt
                    && p.possible
                    && !p.sign_only
                    && p.missing.is_empty()
                    && !p.missing_own_key
            })
    }

    pub fn set_plan(&mut self, plan: Option<RecipientKeyPlan>, cx: &mut Context<Self>) {
        self.plan = plan;
        cx.notify();
    }

    /// Switches encryption on/off/automatic. When the organization requires
    /// encryption the toggle is locked ON and switching off is refused.
    pub fn set_encrypt(
        &mut self,
        encrypt: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Result<(), AppError> {
        if self.required && encrypt == Some(false) {
            return Err(AppError::PolicyDenied);
        }
        self.encrypt = encrypt;
        cx.notify();
        Ok(())
    }

    /// The planned security label for the current state.
    fn status_label(&self) -> String {
        match self.state() {
            None => self.env.t(StringKey::PgpComposeChecking).to_owned(),
            Some(EncryptionToggleState::Encrypted { .. }) => match self.planned_security() {
                PlannedSecurity::OpenPgpPq => {
                    self.env.t(StringKey::PgpComposeEncryptedPq).to_owned()
                }
                PlannedSecurity::Smime => {
                    self.env.t(StringKey::PgpComposeEncryptedSmime).to_owned()
                }
                PlannedSecurity::SignOnly => self.env.label("Nur signiert", "Sign only").to_owned(),
                PlannedSecurity::OpenPgp | PlannedSecurity::Unencrypted => {
                    self.env.t(StringKey::PgpComposeEncrypted).to_owned()
                }
            },
            Some(EncryptionToggleState::Blocked { .. }) => {
                self.env.t(StringKey::PgpComposeBlocked).to_owned()
            }
            Some(EncryptionToggleState::Off | EncryptionToggleState::Plain { .. }) => {
                self.env.t(StringKey::PgpComposePlain).to_owned()
            }
        }
    }

    /// The planned security of the current state (for the send pipeline).
    pub fn planned_security(&self) -> PlannedSecurity {
        let Some(state) = self.state() else {
            return PlannedSecurity::Unencrypted;
        };
        match state {
            EncryptionToggleState::Encrypted { post_quantum, .. } => {
                let plan = self.plan.as_ref();
                if plan.is_some_and(|plan| plan.smime) {
                    PlannedSecurity::Smime
                } else if post_quantum {
                    PlannedSecurity::OpenPgpPq
                } else if plan.is_some_and(|plan| plan.sign_only) {
                    PlannedSecurity::SignOnly
                } else {
                    PlannedSecurity::OpenPgp
                }
            }
            _ => PlannedSecurity::Unencrypted,
        }
    }

    fn reason(&self) -> Option<String> {
        let state = self.state()?;
        match state {
            EncryptionToggleState::Plain {
                missing,
                missing_own_key,
            }
            | EncryptionToggleState::Blocked {
                missing,
                missing_own_key,
                ..
            } => {
                if missing_own_key {
                    Some(self.env.t(StringKey::PgpComposeNoOwnKey).to_owned())
                } else if !missing.is_empty() {
                    Some(i18n::fmt(
                        self.env.language,
                        StringKey::PgpComposeMissing,
                        &[("addrs", &missing.join(", "))],
                    ))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

impl gpui::Render for EncryptionToggle {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let state = self.state();
        let locked = self.required;
        let encrypted = matches!(state, Some(EncryptionToggleState::Encrypted { .. }));
        let blocked = matches!(state, Some(EncryptionToggleState::Blocked { .. }));
        let off = matches!(state, Some(EncryptionToggleState::Off));
        let checking = state.is_none();
        div()
            .debug_selector(|| "encryption-toggle".into())
            .track_focus(&self.focus)
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_sm()
            // While the Add-key panel is open its armored input owns the
            // keyboard (typing, Backspace, ⌘V paste, Esc cancel).
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.add_key_open && this.handle_armored_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &EncryptionSwitchOn, _, cx| {
                let _ = this.set_encrypt(Some(true), cx);
            }))
            .on_action(cx.listener(|this, _: &EncryptionSwitchOff, _, cx| {
                // Locked ON when the organization requires encryption.
                let _ = this.set_encrypt(Some(false), cx);
            }))
            .child(
                div()
                    .debug_selector(|| "encryption-status".into())
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(rgb(if encrypted {
                        p.success
                    } else if blocked {
                        p.danger
                    } else {
                        p.text2
                    }))
                    .child(if encrypted { "🔒" } else { "🔓" }.to_owned())
                    .child(self.status_label()),
            )
            .when_some(self.reason(), |el, reason| {
                el.child(
                    div()
                        .debug_selector(|| "encryption-reason".into())
                        .text_color(rgb(p.text3))
                        .child(reason),
                )
            })
            .when(locked && (encrypted || blocked), |el| {
                el.child(
                    div()
                        .debug_selector(|| "encryption-required".into())
                        .text_color(rgb(p.warning))
                        .child(self.env.t(StringKey::PgpComposeRequired)),
                )
            })
            .when(off, |el| {
                el.child(
                    div()
                        .debug_selector(|| "encryption-switch-on".into())
                        .id("encryption-switch-on")
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_color(rgb(p.accent))
                        .hover(|el| el.bg(rgb(p.accent_subtle)))
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                            let _ = this.set_encrypt(Some(true), cx);
                        }))
                        .child(self.env.t(StringKey::PgpComposeEncrypt)),
                )
            })
            .when((encrypted || blocked) && !locked, |el| {
                el.child(
                    div()
                        .debug_selector(|| "encryption-switch-off".into())
                        .id("encryption-switch-off")
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_color(rgb(p.text3))
                        .hover(|el| el.text_color(rgb(p.danger)))
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                            let _ = this.set_encrypt(Some(false), cx);
                        }))
                        .child(self.env.t(StringKey::PgpComposeSendPlain)),
                )
            })
            .when(checking, |el| {
                el.child(
                    div()
                        .debug_selector(|| "encryption-checking".into())
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::PgpComposeChecking)),
                )
            })
            .when(self.show_add_key_button(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "encryption-add-key".into())
                        .id("encryption-add-key")
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_color(rgb(p.accent))
                        .hover(|el| el.bg(rgb(p.accent_subtle)))
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                            this.open_add_key(cx);
                        }))
                        .child(self.env.label("Schlüssel hinzufügen", "Add key")),
                )
            })
            .when(self.add_key_open, |el| {
                el.child(self.render_add_key_panel(p, cx))
            })
    }
}

impl EncryptionToggle {
    /// The "Add key" action appears when a recipient or own key is missing.
    fn show_add_key_button(&self) -> bool {
        self.plan
            .as_ref()
            .is_some_and(|plan| plan.missing_own_key || !plan.missing.is_empty())
    }

    /// The inline armored-key import panel (ArmoredKeyInput).
    fn render_add_key_panel(
        &self,
        p: &crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let input = self.armored_input.clone();
        let placeholder = self.env.label(
            "-----BEGIN PGP PUBLIC KEY BLOCK-----",
            "-----BEGIN PGP PUBLIC KEY BLOCK-----",
        );
        div()
            .debug_selector(|| "add-key-panel".into())
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .child(
                div().text_xs().text_color(rgb(p.text3)).child(
                    self.env
                        .label("Armored PGP-Block einfügen", "Paste an armored PGP block"),
                ),
            )
            .child(
                div()
                    .debug_selector(|| "add-key-input".into())
                    .text_sm()
                    .min_h(px(40.))
                    .border_b_1()
                    .border_color(rgb(p.accent))
                    .text_color(rgb(if input.is_empty() { p.text3 } else { p.text }))
                    .child(if input.is_empty() {
                        placeholder.to_owned()
                    } else {
                        input
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "add-key-import".into())
                            .id("add-key-import")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                                this.submit_add_key(window, cx);
                            }))
                            .child(self.env.label("Importieren", "Import")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "add-key-cancel".into())
                            .id("add-key-cancel")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_color(rgb(p.text3))
                            .hover(|el| el.text_color(rgb(p.danger)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.close_add_key(cx);
                            }))
                            .child(self.env.label("Abbrechen", "Cancel")),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn plan() -> RecipientKeyPlan {
        RecipientKeyPlan {
            possible: true,
            encrypt: true,
            required: false,
            post_quantum: true,
            smime: false,
            sign_only: false,
            missing: vec![],
            missing_own_key: false,
        }
    }

    #[test]
    fn state_mapping_matches_the_renderer() {
        // No plan yet: nothing shown.
        assert_eq!(encryption_toggle_state(None, None), None);
        // Encrypted, post-quantum.
        assert_eq!(
            encryption_toggle_state(Some(&plan()), None),
            Some(EncryptionToggleState::Encrypted {
                post_quantum: true,
                required: false
            })
        );
        // Possible but switched off.
        let off = RecipientKeyPlan {
            encrypt: false,
            ..plan()
        };
        assert_eq!(
            encryption_toggle_state(Some(&off), None),
            Some(EncryptionToggleState::Off)
        );
        // Automatic with a missing key: goes out plain.
        let missing = RecipientKeyPlan {
            possible: false,
            encrypt: false,
            missing: vec!["lena@ferripost.example".to_owned()],
            ..plan()
        };
        assert_eq!(
            encryption_toggle_state(Some(&missing), None),
            Some(EncryptionToggleState::Plain {
                missing: vec!["lena@ferripost.example".to_owned()],
                missing_own_key: false
            })
        );
        // Asked for, but someone has no key: refused.
        assert_eq!(
            encryption_toggle_state(Some(&missing), Some(true)),
            Some(EncryptionToggleState::Blocked {
                missing: vec!["lena@ferripost.example".to_owned()],
                missing_own_key: false,
                required: false
            })
        );
        // Organization-required and impossible: blocked and required.
        let required = RecipientKeyPlan {
            required: true,
            ..missing.clone()
        };
        assert_eq!(
            encryption_toggle_state(Some(&required), None),
            Some(EncryptionToggleState::Blocked {
                missing: vec!["lena@ferripost.example".to_owned()],
                missing_own_key: false,
                required: true
            })
        );
    }

    #[gpui::test]
    fn org_lock_keeps_encryption_on_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, cx| EncryptionToggle::new(env, true, cx));
            cx.run_until_parked();
            // Before the first plan answer: the checking line renders.
            assert!(cx.debug_bounds("encryption-checking").is_some());

            view.update(cx, |toggle, cx| {
                assert!(toggle.blocks_send());
                toggle.set_plan(
                    Some(RecipientKeyPlan {
                        sign_only: true,
                        ..plan()
                    }),
                    cx,
                );
                assert!(toggle.blocks_send());
                toggle.set_plan(Some(plan()), cx);
                assert!(!toggle.blocks_send());
                assert!(toggle.is_locked_on());
                assert_eq!(toggle.planned_security(), PlannedSecurity::OpenPgpPq);
                // Locked ON: switching off is refused.
                assert!(toggle.set_encrypt(Some(false), cx).is_err());
                assert_eq!(toggle.encrypt, None);
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("encryption-status").is_some());
            assert!(cx.debug_bounds("encryption-required").is_some());
            // The locked toggle offers no "send unencrypted" action.
            assert!(cx.debug_bounds("encryption-switch-off").is_none());

            // Without the org lock the same plan offers the switch-off action.
            let (open_view, cx) = cx.add_window_view(|_, cx| EncryptionToggle::new(env, false, cx));
            open_view.update(cx, |toggle, cx| {
                toggle.set_plan(Some(plan()), cx);
                assert!(toggle.set_encrypt(Some(false), cx).is_ok());
            });
            cx.run_until_parked();
            open_view.read_with(cx, |toggle, _| {
                assert_eq!(toggle.encrypt, Some(false));
            });
        }
    }

    #[test]
    fn organizational_default_reads_the_process_config() {
        // Wiring check: the toggle default mirrors ORG_CONFIG exactly.
        assert_eq!(
            EncryptionToggle::organizational_default(),
            ORG_CONFIG.encryption.require_encryption
        );
    }

    #[test]
    fn from_summary_maps_the_security_projection() {
        use ferripost_security::mail_security::RecipientSecurity;
        let summary = OutgoingSecuritySummary {
            possible: true,
            encrypt: true,
            required: false,
            missing_own_key: false,
            method: Some(SecurityMethod::Smime),
            recipients: vec![
                RecipientSecurity {
                    address: "a@x.example".to_owned(),
                    state: RecipientKeyState::Key,
                    key_changed_at: None,
                },
                RecipientSecurity {
                    address: "b@x.example".to_owned(),
                    state: RecipientKeyState::Missing,
                    key_changed_at: None,
                },
            ],
            sign_only_smime: false,
            bcc_present: false,
        };
        let plan = RecipientKeyPlan::from_summary(&summary);
        assert!(plan.possible);
        assert!(plan.encrypt);
        assert!(!plan.required);
        assert!(plan.smime);
        assert!(!plan.sign_only);
        assert!(!plan.post_quantum);
        assert_eq!(plan.missing, vec!["b@x.example".to_owned()]);
        assert!(!plan.missing_own_key);
        // The mapped plan resolves the toggle out of "Checking…".
        assert!(encryption_toggle_state(Some(&plan), None).is_some());
    }

    #[gpui::test]
    fn add_key_panel_opens_edits_and_validates(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| EncryptionToggle::new(env, false, cx));
        cx.run_until_parked();
        // No plan: no Add-key button, no panel.
        assert!(cx.debug_bounds("encryption-add-key").is_none());
        assert!(cx.debug_bounds("add-key-panel").is_none());

        // A plan with a missing key shows the Add-key button.
        view.update(cx, |toggle, cx| {
            toggle.set_plan(
                Some(RecipientKeyPlan {
                    possible: false,
                    encrypt: false,
                    missing: vec!["b@x.example".to_owned()],
                    ..plan()
                }),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("encryption-add-key").is_some());

        // Open the panel and type an armored block.
        view.update(cx, |toggle, cx| {
            toggle.open_add_key(cx);
            assert!(toggle.is_add_key_open());
            for c in ["-", "-", "B", "E", "G", "I", "N"] {
                let event = gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke {
                        modifiers: gpui::Modifiers::default(),
                        key: c.to_owned(),
                        key_char: Some(c.to_owned()),
                    },
                    is_held: false,
                };
                assert!(toggle.handle_armored_key(&event, cx));
            }
            assert_eq!(toggle.armored_input(), "--BEGIN");
            // Not yet a full armor block.
            assert!(toggle.armored_block().is_none());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("add-key-panel").is_some());
        assert!(cx.debug_bounds("add-key-input").is_some());

        // A full armor block validates; Escape closes the panel.
        view.update(cx, |toggle, cx| {
            toggle.set_armored_input(
                "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nxxxx\n-----END PGP PUBLIC KEY BLOCK-----",
                cx,
            );
            assert!(toggle.armored_block().is_some());
            let esc = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers: gpui::Modifiers::default(),
                    key: "escape".to_owned(),
                    key_char: None,
                },
                is_held: false,
            };
            assert!(toggle.handle_armored_key(&esc, cx));
            assert!(!toggle.is_add_key_open());
            assert!(toggle.armored_input().is_empty());
        });
    }
}
