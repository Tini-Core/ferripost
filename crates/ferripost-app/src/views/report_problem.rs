//! The report-problem dialog: shows the scrubbed
//! local error log as the report text the person would share, lets them add
//! what they were doing, and only then copies it or opens the issue form.
//! Nothing leaves the device without that click.
//!
//! The dialog reads the shared error log and emits events; the host
//! writes the clipboard and opens URLs.

use std::sync::{MutexGuard, PoisonError};

use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{
    ErrorLog, ErrorReportEnv, OrgConfig, ReportTarget, SharedErrorLog, Updates, error_report_title,
    format_error_report, report_open_url,
};
use gpui::{
    Context, Div, FocusHandle, FontWeight, SharedString, Window, actions, div, prelude::*, px,
    relative, rgb,
};

use crate::chrome::sidebar::tooltip_for;
use crate::composer::ComposerEnv;
use crate::icons::IconKind;
use crate::overlays::card::{backdrop, card};
use crate::text_edit::TextField;
use crate::type_scale::{CODE_FONT, TypeScale as _};
use crate::ui_kit::{Button, ButtonKind, Look};

actions!(ferripost, [ReportProblemClose]);

/// Derives the report target from the org config: the organization's support
/// link wins; otherwise the GitHub repo of the update source; otherwise none.
pub fn report_target(config: &OrgConfig) -> ReportTarget {
    if let Some(links) = &config.links
        && let Some(support) = &links.support
    {
        return ReportTarget::Support {
            url: support.clone(),
        };
    }
    if let Some(Updates::Github { repo }) = &config.updates {
        return ReportTarget::Github {
            url: format!("https://github.com/{repo}/issues/new"),
        };
    }
    ReportTarget::None
}

/// Events the dialog emits to its host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReportProblemEvent {
    /// Write the scrubbed report to the clipboard.
    CopyRequested {
        report: String,
    },
    /// Open the report URL (the report was copied first).
    OpenRequested {
        url: String,
    },
    Close,
}

impl gpui::EventEmitter<ReportProblemEvent> for ReportProblemDialog {}

pub struct ReportProblemDialog {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    /// The description field's own key target (typing, backspace, paste).
    description_input: FocusHandle,
    open: bool,
    log: SharedErrorLog,
    env_info: ErrorReportEnv,
    target: ReportTarget,
    description: String,
    status: Option<String>,
}

impl ReportProblemDialog {
    pub fn new(
        env: ComposerEnv,
        log: SharedErrorLog,
        env_info: ErrorReportEnv,
        target: ReportTarget,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.bind_keys([gpui::KeyBinding::new("escape", ReportProblemClose, None)]);
        Self {
            env,
            focus: cx.focus_handle(),
            description_input: cx.focus_handle(),
            open: false,
            log,
            env_info,
            target,
            description: String::new(),
            status: None,
        }
    }

    /// Builds the dialog with the target derived from the org config.
    pub fn from_org_config(
        env: ComposerEnv,
        log: SharedErrorLog,
        env_info: ErrorReportEnv,
        config: &OrgConfig,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(env, log, env_info, report_target(config), cx)
    }

    pub fn env(&self) -> ComposerEnv {
        self.env
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn target(&self) -> &ReportTarget {
        &self.target
    }
    pub fn log_len(&self) -> usize {
        self.log().len()
    }
    fn log(&self) -> MutexGuard<'_, ErrorLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = true;
        self.status = None;
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.emit(ReportProblemEvent::Close);
        cx.notify();
    }

    pub fn set_description(&mut self, text: &str, cx: &mut Context<Self>) {
        self.description = text.to_owned();
        cx.notify();
    }

    /// The scrubbed report markdown (recomputed from the log + description).
    pub fn report(&self) -> String {
        format_error_report(&self.log().list(), &self.env_info, &self.description)
    }

    pub fn title(&self) -> String {
        error_report_title(&self.log().list())
    }

    /// Copy button: emit the report for the clipboard.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        cx.emit(ReportProblemEvent::CopyRequested {
            report: self.report(),
        });
    }

    /// Open button: clipboard first (a long report is cut in the link and
    /// pasted from there), then the report URL.
    pub fn open_report(&mut self, cx: &mut Context<Self>) {
        let report = self.report();
        cx.emit(ReportProblemEvent::CopyRequested {
            report: report.clone(),
        });
        if let Some(url) = report_open_url(&self.target, &self.title(), &report) {
            cx.emit(ReportProblemEvent::OpenRequested { url });
        }
    }

    /// The host set the status line (copied / opened / failed).
    pub fn set_status(&mut self, key: StringKey, cx: &mut Context<Self>) {
        self.status = Some(self.env.t(key).to_owned());
        cx.notify();
    }

    /// Clear log action: empties the log and confirms.
    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log().clear();
        self.status = Some(self.env.t(StringKey::ReportCleared).to_owned());
        cx.notify();
    }
}

impl gpui::Render for ReportProblemDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        div()
            .debug_selector(|| "report-problem-dialog".into())
            .track_focus(&self.focus)
            .size_full()
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ReportProblemClose, _, cx| this.close(cx)))
            .when(self.open, |el| {
                el.child(
                    backdrop("report-problem-scrim", 0.32)
                        .px(px(24.))
                        .py(px(70.))
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                        .child(self.render_card(cx)),
                )
            })
    }
}

impl ReportProblemDialog {
    fn render_card(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let look = Look::new(self.env.theme, p);
        let label = |text: SharedString| {
            div()
                .flex_none()
                .fs_sm()
                .line_tight()
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let description = TextField::bound(
            &self.description_input,
            &self.description,
            p,
            cx,
            |view, text, _| view.description = text.to_owned(),
        );
        let preview = i18n::fmt(
            self.env.language,
            StringKey::ReportPreview,
            &[("n", &self.log_len().to_string())],
        );
        card("report-problem-card", 640., look)
            .max_h_full()
            .gap(px(12.))
            .px(px(22.))
            .py(px(20.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .fs_lg()
                            .line_height(relative(1.3))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.env.t(StringKey::ReportTitle)),
                    )
                    .child(
                        look.icon_button("report-problem-x", IconKind::X, 18., 32., false)
                            .debug_selector(|| "report-problem-x".into())
                            .tooltip(tooltip_for(
                                self.env.t(StringKey::ReportClose).to_owned(),
                                None,
                                self.env.language,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .fs_base()
                    .line_height(relative(1.5))
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ReportIntro)),
            )
            .child(label(self.env.t(StringKey::ReportDescribe).into()))
            .child(
                div().flex_none().w_full().child(
                    description
                        .placeholder(self.env.t(StringKey::ReportDescribePlaceholder))
                        .placeholder_color(p.text2)
                        .multiline()
                        .outlined(look),
                ),
            )
            .child(label(preview.into()))
            .child(
                div()
                    .id("report-problem-preview")
                    .debug_selector(|| "report-problem-preview".into())
                    .flex_initial()
                    .min_h(px(120.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .rounded(look.control())
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.pane))
                    .px(px(12.))
                    .py(px(10.))
                    .fs_sm()
                    .line_height(relative(1.55))
                    .font_family(CODE_FONT)
                    .text_color(rgb(p.text2))
                    .child(self.report()),
            )
            .child(self.render_actions(look, cx))
            .child(
                div()
                    .debug_selector(|| "report-problem-status".into())
                    .flex_none()
                    .min_h(px(16.))
                    .fs_sm()
                    .line_tight()
                    .text_color(rgb(p.text2))
                    .children(self.status.clone()),
            )
    }

    fn render_actions(&self, look: Look, cx: &Context<Self>) -> Div {
        let button =
            |id: &'static str, kind, key, enabled, act: fn(&mut Self, &mut Context<Self>)| {
                let view = cx.weak_entity();
                Button::new(look, kind, id, self.env.t(key))
                    .dialog()
                    .enabled(enabled)
                    .on_click(move |_, cx| {
                        let _ = view.update(cx, act);
                    })
            };
        let open = match self.target {
            ReportTarget::Github { .. } => Some(StringKey::ReportOpenGithub),
            ReportTarget::Support { .. } => Some(StringKey::ReportOpenSupport),
            ReportTarget::None => None,
        };
        // Without a place to report to, copying is all there is to do.
        let copy = match open {
            Some(_) => ButtonKind::Outline,
            None => ButtonKind::Primary,
        };
        let has_entries = !self.log().is_empty();
        div()
            .debug_selector(|| "report-problem-actions".into())
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .mt(px(4.))
            .children(open.map(|key| {
                button(
                    "report-problem-open",
                    ButtonKind::Primary,
                    key,
                    true,
                    Self::open_report,
                )
            }))
            .child(button(
                "report-problem-copy",
                copy,
                StringKey::ReportCopy,
                true,
                Self::copy,
            ))
            .child(button(
                "report-problem-clear",
                ButtonKind::Quiet,
                StringKey::ReportClear,
                has_entries,
                Self::clear_log,
            ))
            .child(div().flex_1())
            .child(button(
                "report-problem-close",
                ButtonKind::Outline,
                StringKey::ReportClose,
                true,
                Self::close,
            ))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use ferripost_core::{ErrorRecordInput, ErrorSource};
    use gpui::{TestAppContext, VisualTestContext};

    fn env_info() -> ErrorReportEnv {
        ErrorReportEnv {
            app_version: "1.2.3".to_owned(),
            platform: "macos".to_owned(),
            arch: "aarch64".to_owned(),
            os_release: "15.0".to_owned(),
            packaged: true,
        }
    }

    fn shared(log: ErrorLog) -> SharedErrorLog {
        std::sync::Arc::new(std::sync::Mutex::new(log))
    }

    fn log_with_error() -> ErrorLog {
        let mut log = ErrorLog::new("1.2.3", 200);
        log.record(
            ErrorRecordInput {
                source: ErrorSource::Main,
                r#where: "sync",
                name: "IoError",
                message: "write failed for jane@example.com",
                stack: None,
                component_stack: None,
            },
            1_700_000_000_000,
        );
        log
    }

    fn collect(
        view: &gpui::Entity<ReportProblemDialog>,
        cx: &mut VisualTestContext,
    ) -> (Rc<RefCell<Vec<ReportProblemEvent>>>, gpui::Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &ReportProblemEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        (events, subscription)
    }

    #[test]
    fn target_derivation_from_org_config() {
        let support = OrgConfig::parse(r#"{"links":{"support":"https://support.example.com"}}"#)
            .expect("valid config");
        assert_eq!(
            report_target(&support),
            ReportTarget::Support {
                url: "https://support.example.com".to_owned(),
            }
        );
        let github =
            OrgConfig::parse(r#"{"updates":{"mode":"github","repo":"example/ferripost"}}"#)
                .expect("valid config");
        assert_eq!(
            report_target(&github),
            ReportTarget::Github {
                url: "https://github.com/example/ferripost/issues/new".to_owned(),
            }
        );
        let none = OrgConfig::parse(r#"{}"#).expect("valid config");
        assert_eq!(report_target(&none), ReportTarget::None);
    }

    #[gpui::test]
    fn description_field_is_editable(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| {
            ReportProblemDialog::new(
                env,
                shared(log_with_error()),
                env_info(),
                ReportTarget::None,
                cx,
            )
        });
        cx.run_until_parked();
        view.update(cx, |d, cx| d.open(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("report-problem-scrim").is_some());

        // Focus the description field and type into it.
        let handle = view.read_with(cx, |d, _| d.description_input.clone());
        cx.update(|window, cx| window.focus(&handle, cx));
        cx.simulate_keystrokes("h e l p");
        cx.run_until_parked();
        view.read_with(cx, |d, _| assert_eq!(d.description, "help"));
        // The report preview carries the typed description.
        view.read_with(cx, |d, _| assert!(d.report().contains("help")));

        // Backspace edits the text too.
        cx.simulate_keystrokes("backspace");
        cx.run_until_parked();
        view.read_with(cx, |d, _| assert_eq!(d.description, "hel"));
    }

    #[gpui::test]
    fn scrim_click_closes_the_dialog(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| {
            ReportProblemDialog::new(
                env,
                shared(log_with_error()),
                env_info(),
                ReportTarget::None,
                cx,
            )
        });
        let (events, _subscription) = collect(&view, cx);
        cx.run_until_parked();
        view.update(cx, |d, cx| d.open(cx));
        cx.run_until_parked();
        let scrim = cx.debug_bounds("report-problem-scrim").expect("scrim");
        let corner = scrim.origin + gpui::point(px(8.), px(8.));
        cx.simulate_click(corner, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(!view.read_with(cx, |d, _| d.is_open()));
        assert_eq!(events.borrow().last(), Some(&ReportProblemEvent::Close));
    }

    #[gpui::test]
    fn dialog_reports_copies_opens_and_clears_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let target = ReportTarget::Github {
                url: "https://github.com/example/ferripost/issues/new".to_owned(),
            };
            let (view, cx) = cx.add_window_view(|_, cx| {
                ReportProblemDialog::new(env, shared(log_with_error()), env_info(), target, cx)
            });
            let (events, _subscription) = collect(&view, cx);
            cx.run_until_parked();
            view.update(cx, |d, cx| d.open(cx));
            cx.run_until_parked();
            for selector in [
                "report-problem-card",
                "report-problem-preview",
                "report-problem-copy",
                "report-problem-open",
                "report-problem-clear",
            ] {
                assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
            }

            // The report is scrubbed and carries the description.
            view.update(cx, |d, cx| d.set_description("I changed a meeting", cx));
            view.read_with(cx, |d, _| {
                let report = d.report();
                assert!(report.contains("I changed a meeting"));
                assert!(report.contains("<email>"));
                assert!(!report.contains("jane@example.com"));
                assert_eq!(d.log_len(), 1);
            });

            // Copy emits the report; open copies first, then the URL.
            view.update(cx, |d, cx| d.copy(cx));
            cx.run_until_parked();
            assert!(matches!(
                events.borrow().last(),
                Some(ReportProblemEvent::CopyRequested { report }) if report.contains("I changed a meeting")
            ));
            view.update(cx, |d, cx| d.open_report(cx));
            cx.run_until_parked();
            {
                let captured = events.borrow();
                assert!(matches!(
                    captured[captured.len() - 2],
                    ReportProblemEvent::CopyRequested { .. }
                ));
                assert!(matches!(
                    captured.last(),
                    Some(ReportProblemEvent::OpenRequested { url })
                        if url.starts_with("https://github.com/example/ferripost/issues/new")
                ));
            }

            // Status line and clear.
            view.update(cx, |d, cx| d.set_status(StringKey::ReportCopied, cx));
            assert_eq!(
                view.read_with(cx, |d, _| d.status().map(str::to_owned)),
                Some("Report copied.".to_owned())
            );
            assert!(cx.debug_bounds("report-problem-status").is_some());
            view.update(cx, |d, cx| d.clear_log(cx));
            cx.run_until_parked();
            assert_eq!(view.read_with(cx, |d, _| d.log_len()), 0);
            assert_eq!(
                view.read_with(cx, |d, _| d.status().map(str::to_owned)),
                Some("Error log deleted.".to_owned())
            );
            view.update(cx, |d, cx| d.close(cx));
            cx.run_until_parked();
            assert_eq!(events.borrow().last(), Some(&ReportProblemEvent::Close));
        }
    }
}
