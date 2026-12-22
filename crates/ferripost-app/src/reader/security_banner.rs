//! Spam and phishing notice above a message.
//!
//! Shows the most serious finding of the local rules and the stored model
//! verdict with its warning signs. Nothing is blocked: the banner informs,
//! the user decides.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use ferripost_security::{ThreatAssessment, ThreatLevel, ThreatSignal, ThreatSignalKind};
use gpui::prelude::*;
use gpui::{App, FontWeight, Window, div, px, rgb};

use crate::reader::ReaderEnv;
use crate::reader::WindowHandler;

/// The localized reason for one signal kind.
fn reason_key(kind: ThreatSignalKind) -> StringKey {
    use ThreatSignalKind::*;
    match kind {
        LinkMismatch => StringKey::PhishReasonLinkMismatch,
        IpLink => StringKey::PhishReasonIpLink,
        PunycodeLink => StringKey::PhishReasonPunycode,
        HomoglyphLink => StringKey::ThreatReasonHomoglyphLink,
        LookalikeLink => StringKey::ThreatReasonLookalikeLink,
        UserinfoLink => StringKey::ThreatReasonUserinfoLink,
        ScriptLink => StringKey::ThreatReasonScriptLink,
        ShortenerLink => StringKey::ThreatReasonShortener,
        MixedScript => StringKey::ThreatReasonMixedScript,
        DangerousAttachment => StringKey::ThreatReasonDangerousAttachment,
        MacroAttachment => StringKey::ThreatReasonMacroAttachment,
        HtmlAttachment => StringKey::ThreatReasonHtmlAttachment,
        DoubleExtension => StringKey::ThreatReasonDoubleExtension,
        SpamPhrases => StringKey::ThreatReasonSpamPhrases,
        DisplayNameDomain => StringKey::PhishReasonDisplayName,
        ReplyToDiffers => StringKey::PhishReasonReplyTo,
        HomoglyphSender => StringKey::ThreatReasonHomoglyphSender,
        LookalikeSender => StringKey::ThreatReasonLookalikeSender,
        BrandFreemail => StringKey::ThreatReasonBrandFreemail,
        BrandOtherDomain => StringKey::ThreatReasonBrandOtherDomain,
        ExecutiveFreemail => StringKey::ThreatReasonExecutiveFreemail,
        DmarcFail => StringKey::ThreatReasonDmarcFail,
        AuthFail => StringKey::ThreatReasonAuthFail,
        ServerSpam => StringKey::ThreatReasonServerSpam,
        InvisibleChars => StringKey::ThreatReasonInvisible,
        BidiControl => StringKey::ThreatReasonBidi,
        CredentialForm => StringKey::ThreatReasonForm,
        UrgencyLanguage => StringKey::ThreatReasonUrgency,
        SensitiveRequest => StringKey::ThreatReasonSensitiveRequest,
        ConfidentialPayment => StringKey::ThreatReasonConfidentialPayment,
        ShoutingSubject => StringKey::ThreatReasonShouting,
        ImageOnly => StringKey::ThreatReasonImageOnly,
        HiddenText => StringKey::ThreatReasonHiddenText,
    }
}

fn reason_text(env: &ReaderEnv, signal: &ThreatSignal) -> String {
    env.fmt(
        reason_key(signal.kind),
        &[("n", signal.count.to_string().as_str())],
    )
}

/// The title to show and whether it is a clear warning. A clear phishing
/// verdict comes first, then clear spam, then the quiet hints. Mail that is
/// already in the junk folder gets no spam notice.
fn headline(assessment: &ThreatAssessment) -> Option<(StringKey, bool)> {
    let spam = if assessment.in_junk {
        ThreatLevel::Clear
    } else {
        assessment.spam.level
    };
    match (assessment.phishing.level, spam) {
        (ThreatLevel::Dangerous, _) => Some((StringKey::PhishingBanner, true)),
        (_, ThreatLevel::Dangerous) => Some((StringKey::SpamBanner, true)),
        (ThreatLevel::Suspicious, _) => Some((StringKey::PhishingSuspiciousBanner, false)),
        (_, ThreatLevel::Suspicious) => Some((StringKey::SpamSuspiciousBanner, false)),
        _ => None,
    }
}

/// The spam/phishing notice above a message body.
pub struct MailSecurityBanner {
    env: ReaderEnv,
    assessment: Option<ThreatAssessment>,
    /// The message is in the inbox, so it can be moved to junk from here.
    can_move: bool,
    on_move_to_junk: Option<WindowHandler>,
}

impl MailSecurityBanner {
    pub fn new(
        env: ReaderEnv,
        assessment: Option<ThreatAssessment>,
        can_move: bool,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            assessment,
            can_move,
            on_move_to_junk: None,
        }
    }

    pub fn set_on_move_to_junk(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_move_to_junk = Some(std::rc::Rc::new(f));
    }

    /// True when there is something to warn about.
    pub fn visible(&self) -> bool {
        self.assessment
            .as_ref()
            .is_some_and(|a| headline(a).is_some())
    }

    /// The localized reasons shown in the banner.
    pub fn reasons(&self) -> Vec<String> {
        self.assessment
            .iter()
            .flat_map(|assessment| &assessment.signals)
            .map(|signal| reason_text(&self.env, signal))
            .collect()
    }
}

impl Render for MailSecurityBanner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let Some((assessment, (title, clear_warning))) = self
            .assessment
            .as_ref()
            .and_then(|assessment| Some((assessment, headline(assessment)?)))
        else {
            return div();
        };
        let (edge, line) = if clear_warning {
            (p.accent, p.accent)
        } else {
            (p.text2, p.border)
        };
        let reasons = self.reasons();
        let on_move = self.on_move_to_junk.clone();
        let note = if assessment.model.is_some() {
            StringKey::PhishingNote
        } else {
            StringKey::SecurityRulesNote
        };
        div()
            .debug_selector(|| "mail-security-banner".into())
            .my(px(12.))
            .flex()
            .border_1()
            .border_l_0()
            .border_color(rgb(line))
            .bg(rgb(p.pane))
            .child(div().flex_none().w(px(3.)).bg(rgb(edge)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(14.))
                    .py(px(10.))
                    .child(
                        div()
                            .fs_md()
                            .line_height(gpui::relative(1.45))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text))
                            .child(self.env.t(title)),
                    )
                    .when(!reasons.is_empty(), |banner| {
                        banner.child(
                            div()
                                .mt(px(6.))
                                .flex()
                                .flex_col()
                                .fs_sm()
                                .text_color(rgb(p.text2))
                                .child(
                                    div()
                                        .fs_xs()
                                        .mb(px(4.))
                                        .child(self.env.t(StringKey::PhishingSignals)),
                                )
                                .children(reasons.into_iter().map(|reason| {
                                    div()
                                        .flex()
                                        .gap(px(8.))
                                        .child("•")
                                        .child(div().flex_1().min_w_0().child(reason))
                                })),
                        )
                    })
                    .child(
                        div()
                            .mt(px(8.))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(12.))
                            .fs_xs()
                            .when(self.can_move && !assessment.in_junk, |row| {
                                row.child(
                                    div()
                                        .debug_selector(|| "move-to-junk".into())
                                        .id("move-to-junk")
                                        .cursor_pointer()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(p.text))
                                        .underline()
                                        .on_click(cx.listener(
                                            move |_, _: &gpui::ClickEvent, window, cx| {
                                                if let Some(callback) = &on_move {
                                                    callback(window, cx);
                                                }
                                            },
                                        ))
                                        .child(self.env.t(StringKey::SecurityMoveToJunk)),
                                )
                            })
                            .child(
                                div()
                                    .debug_selector(|| "security-banner-note".into())
                                    .text_color(rgb(p.text3))
                                    .child(self.env.t(note)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use ferripost_security::{ThreatInput, mail_signals};
    use gpui::TestAppContext;

    fn assessment(address: &str, model: Option<(f64, f64)>, in_junk: bool) -> ThreatAssessment {
        let input = ThreatInput {
            sender_name: Some("PayPal".to_owned()),
            sender_address: Some(address.to_owned()),
            ..ThreatInput::default()
        };
        ThreatAssessment::new(
            mail_signals(&input),
            model.map(|(phishing, spam)| ("clef".to_owned(), Some(phishing), Some(spam))),
            in_junk,
        )
    }

    fn env(lang: Language) -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, lang)
    }

    #[test]
    fn the_most_serious_finding_gives_the_title() {
        let title = |model, in_junk| {
            headline(&assessment("x@paypal.com", Some(model), in_junk)).map(|(key, _)| key)
        };
        assert_eq!(title((0.0, 0.0), false), None);
        assert_eq!(title((1.5, 1.5), false), Some(StringKey::PhishingBanner));
        assert_eq!(title((0.9, 1.5), false), Some(StringKey::SpamBanner));
        assert_eq!(
            title((0.9, 0.9), false),
            Some(StringKey::PhishingSuspiciousBanner)
        );
        assert_eq!(
            title((0.0, 0.9), false),
            Some(StringKey::SpamSuspiciousBanner)
        );
        assert_eq!(title((0.0, 1.5), true), None);
        assert_eq!(title((1.5, 1.5), true), Some(StringKey::PhishingBanner));
    }

    #[test]
    fn every_signal_has_a_reason_with_its_count_filled_in() {
        for lang in [Language::De, Language::En] {
            for kind in ThreatSignalKind::ALL {
                let signal = ThreatSignal {
                    kind: *kind,
                    count: 7,
                    phishing: 1,
                    spam: 1,
                    line: String::new(),
                };
                let reason = reason_text(&env(lang), &signal);
                assert!(!reason.contains("{n}"), "{kind:?}");
                assert_eq!(reason.contains('7'), kind.is_counted(), "{kind:?}");
            }
        }
    }

    #[gpui::test]
    fn the_banner_appears_only_with_a_finding(cx: &mut TestAppContext) {
        for (address, shown) in [("x@paypal.com", false), ("x@paypa1.com", true)] {
            let (view, cx) = cx.add_window_view(|_, cx| {
                MailSecurityBanner::new(
                    env(Language::En),
                    Some(assessment(address, None, false)),
                    true,
                    cx,
                )
            });
            cx.run_until_parked();
            view.read_with(cx, |view, _| assert_eq!(view.visible(), shown));
            assert_eq!(cx.debug_bounds("mail-security-banner").is_some(), shown);
            assert_eq!(cx.debug_bounds("move-to-junk").is_some(), shown);
        }
    }

    #[gpui::test]
    fn junk_can_only_be_reported_from_the_inbox(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            MailSecurityBanner::new(
                env(Language::De),
                Some(assessment("x@paypa1.com", None, false)),
                false,
                cx,
            )
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("security-banner-note").is_some());
        assert!(cx.debug_bounds("move-to-junk").is_none());
    }

    #[gpui::test]
    fn moving_to_junk_reports_the_click(cx: &mut TestAppContext) {
        let clicked = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = clicked.clone();
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut banner = MailSecurityBanner::new(
                env(Language::En),
                Some(assessment("x@paypa1.com", None, false)),
                true,
                cx,
            );
            banner.set_on_move_to_junk(move |_, _| seen.set(true));
            banner
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("move-to-junk").expect("button");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        assert!(clicked.get());
    }
}
