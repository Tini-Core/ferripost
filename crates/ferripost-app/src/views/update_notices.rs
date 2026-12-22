//! Update notices:
//! one persistent banner — a later notice replaces the earlier one instead of
//! stacking. `Available { version, release_url }` offers Download,
//! `Ready { version }` offers Restart. Notices are suppressed in `local_only`
//! mode or when `ORG_CONFIG.updates` is `Off`.
//!
//! The banner emits events; the host opens the release URL or installs the
//! update.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{OrgConfig, Updates};
use gpui::{ClickEvent, Context, ElementId, FocusHandle, Window, div, prelude::*, px, rgb};

use crate::composer::ComposerEnv;

/// One update notice.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateNotice {
    Available {
        version: String,
        release_url: String,
    },
    Ready {
        version: String,
    },
}

/// Suppressed in `local_only` mode or when the org config turns updates off.
pub fn updates_suppressed(config: &OrgConfig, local_only: bool) -> bool {
    local_only || matches!(config.updates, Some(Updates::Off))
}

/// The notice state model: a single replacing notice.
#[derive(Default)]
pub struct UpdateNotices {
    current: Option<UpdateNotice>,
    suppressed: bool,
}

impl UpdateNotices {
    pub fn new(suppressed: bool) -> Self {
        Self {
            current: None,
            suppressed,
        }
    }

    pub fn from_org_config(config: &OrgConfig, local_only: bool) -> Self {
        Self::new(updates_suppressed(config, local_only))
    }

    pub fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    pub fn current(&self) -> Option<&UpdateNotice> {
        self.current.as_ref()
    }

    /// Push a notice: a later notice replaces the earlier one. Returns false
    /// when suppressed (the notice is dropped, nothing shows).
    pub fn push(&mut self, notice: UpdateNotice) -> bool {
        if self.suppressed {
            return false;
        }
        self.current = Some(notice);
        true
    }

    pub fn push_available(&mut self, version: &str, release_url: &str) -> bool {
        self.push(UpdateNotice::Available {
            version: version.to_owned(),
            release_url: release_url.to_owned(),
        })
    }

    pub fn push_ready(&mut self, version: &str) -> bool {
        self.push(UpdateNotice::Ready {
            version: version.to_owned(),
        })
    }

    pub fn dismiss(&mut self) {
        self.current = None;
    }
}

/// Events the banner emits to its host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateNoticeEvent {
    /// Download action: open the release URL.
    OpenDownload {
        url: String,
    },
    /// Restart action: install the ready update.
    RestartRequested,
    Dismissed,
}

impl gpui::EventEmitter<UpdateNoticeEvent> for UpdateNoticeBanner {}

/// The persistent update banner.
pub struct UpdateNoticeBanner {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    notices: UpdateNotices,
}

impl UpdateNoticeBanner {
    pub fn new(env: ComposerEnv, notices: UpdateNotices, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            notices,
        }
    }

    pub fn env(&self) -> ComposerEnv {
        self.env
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn notices(&self) -> &UpdateNotices {
        &self.notices
    }

    /// The host pushed an update-available notice.
    pub fn push_available(&mut self, version: &str, release_url: &str, cx: &mut Context<Self>) {
        self.notices.push_available(version, release_url);
        cx.notify();
    }

    /// The host pushed an update-ready notice.
    pub fn push_ready(&mut self, version: &str, cx: &mut Context<Self>) {
        self.notices.push_ready(version);
        cx.notify();
    }

    /// The action button: Download opens the release URL, Restart installs.
    pub fn run_action(&mut self, cx: &mut Context<Self>) {
        match self.notices.current() {
            Some(UpdateNotice::Available { release_url, .. }) => {
                cx.emit(UpdateNoticeEvent::OpenDownload {
                    url: release_url.clone(),
                });
            }
            Some(UpdateNotice::Ready { .. }) => {
                cx.emit(UpdateNoticeEvent::RestartRequested);
            }
            None => {}
        }
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.notices.dismiss();
        cx.emit(UpdateNoticeEvent::Dismissed);
        cx.notify();
    }
}

impl gpui::Render for UpdateNoticeBanner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let notice = self.notices.current().cloned();
        div()
            .debug_selector(|| "update-notice-banner".into())
            .track_focus(&self.focus)
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(p.app))
            .text_color(rgb(p.text))
            .when_some(notice, |el, notice| {
                let (text, action_label) = match &notice {
                    UpdateNotice::Available { version, .. } => (
                        i18n::fmt(
                            self.env.language,
                            StringKey::UpdateAvailable,
                            &[("v", version)],
                        ),
                        self.env.t(StringKey::UpdateDownload),
                    ),
                    UpdateNotice::Ready { version } => (
                        i18n::fmt(self.env.language, StringKey::UpdateReady, &[("v", version)]),
                        self.env.t(StringKey::UpdateRestart),
                    ),
                };
                let action_id = ElementId::Integer(1);
                let dismiss_id = ElementId::Integer(2);
                el.child(
                    div()
                        .debug_selector(|| "update-notice".into())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.accent_subtle))
                        .fs_md()
                        .child(div().flex_1().child(text))
                        .child(
                            div()
                                .debug_selector(|| "update-notice-action".into())
                                .id(action_id)
                                .cursor_pointer()
                                .px_3()
                                .py_1()
                                .corner(6.)
                                .bg(rgb(p.accent))
                                .fs_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .hover(|el| el.bg(rgb(p.accent_hover)))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.run_action(cx);
                                }))
                                .child(action_label.to_owned()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "update-notice-dismiss".into())
                                .id(dismiss_id)
                                .cursor_pointer()
                                .px_2()
                                .text_color(rgb(p.text3))
                                .hover(|el| el.text_color(rgb(p.text)))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.dismiss(cx);
                                }))
                                .child("×"),
                        ),
                )
            })
            .child(div().h(px(0.)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::{TestAppContext, VisualTestContext};

    fn collect(
        view: &gpui::Entity<UpdateNoticeBanner>,
        cx: &mut VisualTestContext,
    ) -> (Rc<RefCell<Vec<UpdateNoticeEvent>>>, gpui::Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &UpdateNoticeEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        (events, subscription)
    }

    #[test]
    fn suppression_and_replacing_model() {
        let off = OrgConfig::parse(r#"{"updates":{"mode":"off"}}"#).expect("valid config");
        assert!(updates_suppressed(&off, false));
        let github = OrgConfig::parse(r#"{"updates":{"mode":"github","repo":"a/b"}}"#)
            .expect("valid config");
        assert!(!updates_suppressed(&github, false));
        assert!(updates_suppressed(&github, true));

        let mut notices = UpdateNotices::new(false);
        assert!(notices.push_available("1.1.0", "https://example.com/release"));
        assert!(notices.push_ready("1.1.0"));
        // A later notice replaces the earlier one instead of stacking.
        assert_eq!(
            notices.current(),
            Some(&UpdateNotice::Ready {
                version: "1.1.0".to_owned(),
            })
        );
        notices.dismiss();
        assert_eq!(notices.current(), None);

        let mut suppressed = UpdateNotices::from_org_config(&off, false);
        assert!(suppressed.is_suppressed());
        assert!(!suppressed.push_ready("1.1.0"));
        assert_eq!(suppressed.current(), None);
    }

    #[gpui::test]
    fn banner_renders_actions_and_dismisses_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, cx| {
                UpdateNoticeBanner::new(env, UpdateNotices::new(false), cx)
            });
            let (events, _subscription) = collect(&view, cx);
            cx.run_until_parked();

            // Available: Download action opens the release URL.
            view.update(cx, |b, cx| {
                b.push_available("1.1.0", "https://example.com/release", cx)
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("update-notice").is_some());
            assert!(cx.debug_bounds("update-notice-action").is_some());
            view.update(cx, |b, cx| b.run_action(cx));
            cx.run_until_parked();
            assert_eq!(
                events.borrow().as_slice(),
                [UpdateNoticeEvent::OpenDownload {
                    url: "https://example.com/release".to_owned(),
                }]
            );

            // Ready replaces Available: Restart action.
            view.update(cx, |b, cx| b.push_ready("1.1.0", cx));
            cx.run_until_parked();
            view.update(cx, |b, cx| b.run_action(cx));
            cx.run_until_parked();
            assert_eq!(
                events.borrow().last(),
                Some(&UpdateNoticeEvent::RestartRequested)
            );

            // Dismiss clears the notice.
            view.update(cx, |b, cx| b.dismiss(cx));
            cx.run_until_parked();
            assert_eq!(events.borrow().last(), Some(&UpdateNoticeEvent::Dismissed));
            assert!(view.read_with(cx, |b, _| b.notices().current().is_none()));
        }
    }

    #[gpui::test]
    fn suppressed_banner_shows_nothing(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::De);
        let (view, cx) =
            cx.add_window_view(|_, cx| UpdateNoticeBanner::new(env, UpdateNotices::new(true), cx));
        cx.run_until_parked();
        view.update(cx, |b, cx| b.push_ready("1.1.0", cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |b, _| b.notices().current().is_none()));
    }
}
