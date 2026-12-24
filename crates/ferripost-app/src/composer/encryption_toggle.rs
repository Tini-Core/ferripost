//! Composer encryption toggle.
//!
//! A line that always says whether the email will go out end-to-end encrypted
//! (OpenPGP PQ, OpenPGP, S/MIME, sign only, or unencrypted), with the one
//! action that fits. When the organization requires encryption
//! (`ORG_CONFIG.encryption.require_encryption`) the toggle is locked ON and
//! sending unencrypted is refused.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;

use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{AppError, ORG_CONFIG};
use ferripost_security::mail_security::{
    OutgoingSecuritySummary, RecipientKeyState, RecipientSecurity, SecurityMethod,
};
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use crate::chrome::sidebar::tooltip_for;
use crate::text_edit::TextField;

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
    /// Recipients whose key is new since the last mail.
    pub changed: Vec<String>,
}

impl RecipientKeyPlan {
    /// Builds the composer's plan from the `ferripost_security` non-secret UI
    /// projection — the resolution bridge. Key material never leaves the
    /// security crate; only this summary crosses into the composer, so the
    /// toggle stops showing "Checking encryption…" once a plan is resolved.
    pub fn from_summary(summary: &OutgoingSecuritySummary) -> Self {
        let addresses = |wanted: fn(&RecipientSecurity) -> bool| {
            let found = summary.recipients.iter().filter(|r| wanted(r));
            found.map(|r| r.address.clone()).collect()
        };
        Self {
            possible: summary.possible,
            encrypt: summary.encrypt,
            required: summary.required,
            // Post-quantum is a subkey detail the non-secret summary does not
            // expose; the composer shows it only when the plan reports it.
            post_quantum: false,
            smime: summary.method == Some(SecurityMethod::Smime),
            sign_only: summary.sign_only_smime,
            missing: addresses(|r| r.state == RecipientKeyState::Missing),
            missing_own_key: summary.missing_own_key,
            changed: addresses(|r| r.key_changed_at.is_some()),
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

/// What the encryption line asks for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EncryptionEvent {
    /// The user switched encryption on or off.
    Changed,
    /// An armored public key to store.
    ImportKey(String),
}

impl gpui::EventEmitter<EncryptionEvent> for EncryptionToggle {}

/// The encryption line of the composer.
pub struct EncryptionToggle {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    key_focus: FocusHandle,
    plan: Option<RecipientKeyPlan>,
    /// `None` = automatic mode.
    encrypt: Option<bool>,
    /// Organization-enforced encryption: locked ON.
    required: bool,
    /// The inline "Add key" import panel is open.
    add_key_open: bool,
    /// The armored key block being pasted into the import panel.
    armored_input: String,
    /// The answer to the last import.
    import_note: Option<String>,
}

impl EncryptionToggle {
    /// `required` comes from `ORG_CONFIG.encryption.require_encryption` (see
    /// [`EncryptionToggle::organizational_default`]).
    pub fn new(env: ComposerEnv, required: bool, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            key_focus: cx.focus_handle(),
            plan: None,
            encrypt: None,
            required,
            add_key_open: false,
            armored_input: String::new(),
            import_note: None,
        }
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
        self.import_note = None;
        cx.notify();
    }

    pub fn set_armored_input(&mut self, input: &str, cx: &mut Context<Self>) {
        self.armored_input = input.to_owned();
        cx.notify();
    }

    /// The validated armored key block, or `None` when the input is not a
    /// PGP armor block (the panel stays open so nothing is silently dropped).
    pub fn armored_block(&self) -> Option<String> {
        let block = self.armored_input.trim();
        block.contains("BEGIN PGP").then(|| block.to_owned())
    }

    /// Hands the key block over for import. The panel stays open until the
    /// key is known to fit. Returns `false` when the input is no key.
    pub fn submit_add_key(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(block) = self.armored_block() else {
            return false;
        };
        cx.emit(EncryptionEvent::ImportKey(block));
        true
    }

    /// Why an imported key does not help, shown under the key field.
    pub fn set_import_note(&mut self, note: Option<String>, cx: &mut Context<Self>) {
        self.import_note = note;
        cx.notify();
    }

    /// Whether one of these addresses was waiting for a key.
    pub fn is_missing_any(&self, addresses: &[String]) -> bool {
        self.plan.as_ref().is_some_and(|plan| {
            plan.missing
                .iter()
                .any(|missing| addresses.iter().any(|a| a.eq_ignore_ascii_case(missing)))
        })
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
        cx.emit(EncryptionEvent::Changed);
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
            EncryptionToggleState::Encrypted { .. } | EncryptionToggleState::Off => {
                let changed = &self.plan.as_ref()?.changed;
                (!changed.is_empty()).then(|| {
                    i18n::fmt(
                        self.env.language,
                        StringKey::PgpComposeKeyChanged,
                        &[("addrs", &changed.join(", "))],
                    )
                })
            }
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
        // Unencrypted mail stands out, but only as a line, never as a dialog.
        let (line, text) = if encrypted {
            (p.success, p.success)
        } else if checking {
            (p.border_strong, p.text2)
        } else {
            (p.danger, p.danger)
        };
        let action = |id: &'static str, label: String, quiet: bool| {
            div()
                .debug_selector(move || id.into())
                .id(id)
                .cursor_pointer()
                .font_weight(if quiet {
                    gpui::FontWeight::MEDIUM
                } else {
                    gpui::FontWeight::SEMIBOLD
                })
                .underline()
                .text_color(rgb(if quiet { p.text2 } else { p.accent }))
                .child(label)
        };
        let missing = self.plan.as_ref().map_or(0, |plan| plan.missing.len());
        div()
            .debug_selector(|| "encryption-toggle".into())
            .track_focus(&self.focus)
            .flex_none()
            .fs_sm()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.add_key_open && event.keystroke.key == "escape" {
                    this.close_add_key(cx);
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
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(10.))
                    .gap_y(px(4.))
                    .px(px(14.))
                    .py(px(8.))
                    .border_l(px(3.))
                    .border_color(rgb(line))
                    .when(!encrypted && !checking, |el| el.bg(rgb(p.danger_subtle)))
                    .child(
                        div()
                            .debug_selector(|| "encryption-status".into())
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(text))
                            .when(encrypted, |el| {
                                el.child(crate::icons::icon(
                                    crate::icons::IconKind::Lock,
                                    14.,
                                    rgb(text),
                                ))
                            })
                            .child(self.status_label()),
                    )
                    .when_some(self.reason(), |el, reason| {
                        el.child(
                            div()
                                .debug_selector(|| "encryption-reason".into())
                                .min_w_0()
                                .text_color(rgb(p.text2))
                                .child(reason),
                        )
                    })
                    .when(locked && (encrypted || blocked), |el| {
                        el.child(
                            div()
                                .debug_selector(|| "encryption-required".into())
                                .text_color(rgb(p.text2))
                                .child(self.env.t(StringKey::PgpComposeRequired)),
                        )
                    })
                    .child(
                        div()
                            .ml_auto()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(12.))
                            .gap_y(px(4.))
                            .when(self.show_add_key_button(), |el| {
                                let label = if missing > 1 {
                                    StringKey::PgpComposeAddKeys
                                } else {
                                    StringKey::PgpComposeAddKey
                                };
                                el.child(
                                    action(
                                        "encryption-add-key",
                                        self.env.t(label).to_owned(),
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |this, _: &gpui::ClickEvent, _, cx| {
                                            if this.add_key_open {
                                                this.close_add_key(cx);
                                            } else {
                                                this.open_add_key(cx);
                                            }
                                        },
                                    )),
                                )
                            })
                            .when(off, |el| {
                                let label = self.env.t(StringKey::PgpComposeEncrypt).to_owned();
                                let hint = self.env.t(StringKey::PgpComposeSwitchOn).to_owned();
                                el.child(
                                    action("encryption-switch-on", label, false)
                                        .tooltip(tooltip_for(hint, None, self.env.language))
                                        .on_click(cx.listener(
                                            |this, _: &gpui::ClickEvent, _, cx| {
                                                let _ = this.set_encrypt(Some(true), cx);
                                            },
                                        )),
                                )
                            })
                            .when((encrypted || blocked) && !locked, |el| {
                                let label = self.env.t(StringKey::PgpComposeSendPlain).to_owned();
                                let hint = self.env.t(StringKey::PgpComposeSwitchOff).to_owned();
                                el.child(
                                    action("encryption-switch-off", label, true)
                                        .when(encrypted, |el| {
                                            el.tooltip(tooltip_for(hint, None, self.env.language))
                                        })
                                        .on_click(cx.listener(
                                            |this, _: &gpui::ClickEvent, _, cx| {
                                                let _ = this.set_encrypt(Some(false), cx);
                                            },
                                        )),
                                )
                            }),
                    ),
            )
            .when(self.add_key_open, |el| {
                el.child(self.render_add_key_panel(p, cx))
            })
    }
}

impl EncryptionToggle {
    /// The "Add key" action appears when only a recipient's key is missing.
    fn show_add_key_button(&self) -> bool {
        self.plan
            .as_ref()
            .is_some_and(|plan| !plan.missing_own_key && !plan.missing.is_empty())
            && !matches!(self.state(), Some(EncryptionToggleState::Off))
    }

    /// The inline armored-key import panel (ArmoredKeyInput).
    fn render_add_key_panel(
        &self,
        p: &'static crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .debug_selector(|| "add-key-panel".into())
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .corner(6.)
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .child(
                div().fs_xs().text_color(rgb(p.text3)).child(i18n::fmt(
                    self.env.language,
                    StringKey::PgpComposeAddKeyHead,
                    &[(
                        "addrs",
                        &self
                            .plan
                            .as_ref()
                            .map(|plan| plan.missing.join(", "))
                            .unwrap_or_default(),
                    )],
                )),
            )
            .child(
                div()
                    .debug_selector(|| "add-key-input".into())
                    .fs_md()
                    .min_h(px(40.))
                    .border_b_1()
                    .border_color(rgb(p.accent))
                    .max_h(px(160.))
                    .id("add-key-input")
                    .overflow_y_scroll()
                    .child(
                        TextField::bound(
                            &self.key_focus,
                            &self.armored_input,
                            p,
                            cx,
                            |toggle, text, cx| toggle.set_armored_input(text, cx),
                        )
                        .placeholder("-----BEGIN PGP PUBLIC KEY BLOCK-----")
                        .multiline()
                        .max_chars(usize::MAX),
                    ),
            )
            .when_some(self.import_note.clone(), |el, note| {
                el.child(
                    div()
                        .debug_selector(|| "add-key-note".into())
                        .text_color(rgb(p.accent))
                        .child(note),
                )
            })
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
                            .corner(6.)
                            .bg(rgb(p.accent))
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                this.submit_add_key(cx);
                            }))
                            .child(self.env.t(StringKey::PgpImportSubmit)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "add-key-cancel".into())
                            .id("add-key-cancel")
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .corner(6.)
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
            changed: vec![],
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
            assert!(cx.debug_bounds("encryption-status").is_some());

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
                    key_changed_at: Some(std::time::SystemTime::UNIX_EPOCH),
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
        assert_eq!(plan.changed, ["a@x.example"]);
        assert!(!plan.missing_own_key);
        // The mapped plan resolves the toggle out of "Checking…".
        assert!(encryption_toggle_state(Some(&plan), None).is_some());
    }

    #[gpui::test]
    fn a_new_key_of_a_recipient_is_pointed_out(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| EncryptionToggle::new(env, false, cx));
        for encrypt in [true, false] {
            let reason = view.update(cx, |toggle, cx| {
                let changed = vec!["anna@x.example".to_owned()];
                toggle.set_plan(
                    Some(RecipientKeyPlan {
                        possible: true,
                        encrypt,
                        changed,
                        missing: Vec::new(),
                        ..plan()
                    }),
                    cx,
                );
                toggle.reason()
            });
            assert!(reason.is_some_and(|text| text.starts_with("new key for anna@x.example")));
        }
        cx.run_until_parked();
        assert!(cx.debug_bounds("encryption-reason").is_some());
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
        });
        let focus = view.read_with(cx, |toggle, _| toggle.key_focus.clone());
        cx.update(|window, _| window.focus(&focus));
        cx.simulate_input("--BEGIN");
        view.read_with(cx, |toggle, _| {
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
        });
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |toggle, _| {
            assert!(!toggle.is_add_key_open());
            assert!(toggle.armored_input().is_empty());
        });
    }
}
