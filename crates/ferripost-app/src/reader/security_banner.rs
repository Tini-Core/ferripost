//! Mail security banner.
//!
//! Renders the local [`ThreatAssessment`]: a calm warning banner for
//! `Suspicious`, a clear danger banner for `Dangerous`, each with localized
//! reasons. Nothing is blocked — the banner informs, the user decides.

use ferripost_core::i18n::StringKey;
use ferripost_security::{ThreatAssessment, ThreatLevel, ThreatSignal, ThreatSignalKind};
use gpui::prelude::*;
use gpui::{App, FontWeight, Window, div, rgb};

use crate::reader::ReaderEnv;
use crate::reader::WindowHandler;

/// Maps a signal kind to its localized reason string when the string table
/// has one for it.
fn reason_key(kind: ThreatSignalKind) -> Option<StringKey> {
    use ThreatSignalKind::*;
    Some(match kind {
        ReplyToMismatch => StringKey::PhishReasonReplyTo,
        DisplayNameSpoof => StringKey::PhishReasonDisplayName,
        AuthFailure => StringKey::ThreatReasonAuthFail,
        ServerSpamFlag => StringKey::ThreatReasonServerSpam,
        ScriptInHtml => StringKey::ThreatReasonScriptLink,
        InvisibleChars => StringKey::ThreatReasonInvisible,
        BidiControls => StringKey::ThreatReasonBidi,
        BrandImpersonation => StringKey::ThreatReasonBrandOtherDomain,
        HomoglyphDomain => StringKey::ThreatReasonHomoglyphLink,
        LookalikeDomain => StringKey::ThreatReasonLookalikeLink,
        LinkMismatch => StringKey::PhishReasonLinkMismatch,
        PunycodeLink => StringKey::PhishReasonPunycode,
        IpLink => StringKey::PhishReasonIpLink,
        UserinfoLink => StringKey::ThreatReasonUserinfoLink,
        DangerousAttachment => StringKey::ThreatReasonDangerousAttachment,
        DoubleExtension => StringKey::ThreatReasonDoubleExtension,
        UrgencyCue => StringKey::ThreatReasonUrgency,
    })
}

/// The human-readable reason for one signal: localized when the string table
/// has a key for the kind, else the analyzer's detail text.
fn reason_text(env: &ReaderEnv, signal: &ThreatSignal) -> String {
    match reason_key(signal.kind) {
        Some(key) => env.t(key).to_owned(),
        None => signal.detail.clone(),
    }
}

/// The spam/phishing notice above a message body.
pub struct MailSecurityBanner {
    env: ReaderEnv,
    assessment: Option<ThreatAssessment>,
    on_move_to_spam: Option<WindowHandler>,
}

impl MailSecurityBanner {
    pub fn new(
        env: ReaderEnv,
        assessment: Option<ThreatAssessment>,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            assessment,
            on_move_to_spam: None,
        }
    }

    /// Registers the "Move to Spam" handler.
    pub fn on_move_to_spam(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_move_to_spam = Some(std::rc::Rc::new(f));
        self
    }

    /// True when there is something to warn about.
    pub fn visible(&self) -> bool {
        self.assessment
            .as_ref()
            .is_some_and(|assessment| assessment.level != ThreatLevel::Clear)
    }

    /// The localized reasons shown in the banner (at most three).
    pub fn reasons(&self) -> Vec<String> {
        self.assessment
            .as_ref()
            .map(|assessment| {
                assessment
                    .signals
                    .iter()
                    .take(3)
                    .map(|signal| reason_text(&self.env, signal))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Render for MailSecurityBanner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let on_move_to_spam = self.on_move_to_spam.clone();
        match &self.assessment {
            Some(assessment) if assessment.level != ThreatLevel::Clear => {
                let dangerous = assessment.level == ThreatLevel::Dangerous;
                let (bg, accent, title) = if dangerous {
                    (
                        p.danger_subtle,
                        p.danger,
                        self.env.t(StringKey::PhishingBanner),
                    )
                } else {
                    (
                        p.warning_subtle,
                        p.warning,
                        self.env.t(StringKey::PhishingSuspiciousBanner),
                    )
                };
                let reasons = self.reasons();
                div()
                    .debug_selector(|| "mail-security-banner".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(accent))
                    .bg(rgb(bg))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(accent))
                            .child(title),
                    )
                    .children(reasons.iter().map(|reason| {
                        div()
                            .text_xs()
                            .text_color(rgb(p.text2))
                            .child(format!("• {reason}"))
                    }))
                    .child(
                        div().mt_1().flex().items_center().gap_2().child(
                            div()
                                .debug_selector(|| "move-to-spam".into())
                                .id("move-to-spam")
                                .cursor_pointer()
                                .text_xs()
                                .text_color(rgb(accent))
                                .underline()
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(callback) = &on_move_to_spam {
                                            callback(window, cx);
                                        }
                                    },
                                ))
                                .child(self.env.label("Als Spam markieren", "Move to Spam")),
                        ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "security-banner-footer".into())
                            .mt_1()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(self.env.label(
                                "Lokale Regeln und das Modell prüfen diese Mail – keine Garantie.",
                                "Checked by local rules and the model — not a guarantee.",
                            )),
                    )
            }
            _ => div(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use ferripost_security::ThreatSignal;
    use gpui::TestAppContext;

    fn assessment(level: ThreatLevel) -> ThreatAssessment {
        ThreatAssessment {
            level,
            score: 0.5,
            signals: vec![
                ThreatSignal {
                    kind: ThreatSignalKind::LinkMismatch,
                    severity: 0.8,
                    detail: "link text leads elsewhere".to_owned(),
                },
                ThreatSignal {
                    kind: ThreatSignalKind::UrgencyCue,
                    severity: 0.3,
                    detail: "urgent wording".to_owned(),
                },
            ],
        }
    }

    #[gpui::test]
    fn banner_renders_for_suspicious_and_dangerous_only(cx: &mut TestAppContext) {
        for (level, expected) in [
            (ThreatLevel::Clear, false),
            (ThreatLevel::Suspicious, true),
            (ThreatLevel::Dangerous, true),
        ] {
            let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
            let (view, cx) = cx
                .add_window_view(|_, cx| MailSecurityBanner::new(env, Some(assessment(level)), cx));
            cx.run_until_parked();
            view.read_with(cx, |view, _| assert_eq!(view.visible(), expected));
            assert_eq!(
                cx.debug_bounds("mail-security-banner").is_some(),
                expected,
                "{level:?}"
            );
        }
        // No assessment at all: nothing renders.
        let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| MailSecurityBanner::new(env, None, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(!view.visible()));
        assert!(cx.debug_bounds("mail-security-banner").is_none());
    }

    #[gpui::test]
    fn banner_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let (view, cx) = cx.add_window_view(|_, cx| {
                    MailSecurityBanner::new(env, Some(assessment(ThreatLevel::Dangerous)), cx)
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("mail-security-banner").is_some(),
                    "{theme:?} {mode:?}"
                );
                view.read_with(cx, |view, _| {
                    assert_eq!(view.reasons().len(), 2);
                });
            }
        }
    }

    #[test]
    fn reasons_are_localized_per_signal_kind() {
        let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let signal = ThreatSignal {
            kind: ThreatSignalKind::PunycodeLink,
            severity: 0.9,
            detail: "xn--".to_owned(),
        };
        let reason = reason_text(&env, &signal);
        assert_eq!(reason, env.t(StringKey::PhishReasonPunycode));
        assert_ne!(reason, "xn--");
    }

    #[gpui::test]
    fn banner_offers_move_to_spam_and_footer_note(cx: &mut TestAppContext) {
        let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| {
            MailSecurityBanner::new(env, Some(assessment(ThreatLevel::Suspicious)), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("move-to-spam").is_some());
        assert!(cx.debug_bounds("security-banner-footer").is_some());
        view.read_with(cx, |view, _| assert!(view.visible()));

        // A clear assessment renders no banner, hence no button.
        let env2 = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (_view, cx) = cx.add_window_view(|_, cx| {
            MailSecurityBanner::new(env2, Some(assessment(ThreatLevel::Clear)), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("move-to-spam").is_none());
    }
}
