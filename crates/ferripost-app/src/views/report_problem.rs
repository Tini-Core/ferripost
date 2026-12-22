//! The report-problem dialog: shows the scrubbed
//! local error log as the report text the person would share, lets them add
//! what they were doing, and only then copies it or opens the issue form.
//! Nothing leaves the device without that click.
//!
//! The dialog owns the [`ErrorLog`] snapshot and emits events; the host
//! writes the clipboard and opens URLs.

use crate::type_scale::TypeScale as _;
use std::cell::Cell;

use ferripost_core::i18n::{self, StringKey};
use ferripost_core::{
    ErrorLog, ErrorReportEnv, OrgConfig, ReportTarget, Updates, error_report_title,
    format_error_report, report_open_url,
};
use gpui::{
    ClickEvent, Context, ElementId, FocusHandle, Window, actions, div, prelude::*, px, rgb,
};

use crate::composer::ComposerEnv;

use super::input_box;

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
    log: ErrorLog,
    env_info: ErrorReportEnv,
    target: ReportTarget,
    description: String,
    status: Option<String>,
}

impl ReportProblemDialog {
    pub fn new(
        env: ComposerEnv,
        log: ErrorLog,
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
        log: ErrorLog,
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
        self.log.len()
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
        format_error_report(&self.log.list(), &self.env_info, &self.description)
    }

    pub fn title(&self) -> String {
        error_report_title(&self.log.list())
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
        self.log.clear();
        self.status = Some(self.env.t(StringKey::ReportCleared).to_owned());
        cx.notify();
    }
}

impl gpui::Render for ReportProblemDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let ids = Cell::new(0u64);
        let open = self.open;
        div()
            .debug_selector(|| "report-problem-dialog".into())
            .track_focus(&self.focus)
            .size_full()
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ReportProblemClose, _, cx| this.close(cx)))
            .when(open, |el| {
                el.child(
                    div()
                        .id("report-problem-scrim")
                        .debug_selector(|| "report-problem-scrim".into())
                        .absolute()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::black().opacity(0.32))
                        // Click outside the card closes the dialog.
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                        .child(
                            div()
                                .id("report-problem-card-stop")
                                .on_click(|_, _, cx: &mut gpui::App| cx.stop_propagation())
                                .child(self.render_card(cx, &ids)),
                        ),
                )
            })
    }
}

impl ReportProblemDialog {
    fn render_card(&self, cx: &Context<Self>, ids: &Cell<u64>) -> gpui::Div {
        let p = self.env.palette();
        let close_id = ids.get();
        ids.set(close_id + 1);
        let copy_id = ids.get();
        ids.set(copy_id + 1);
        let clear_id = ids.get();
        ids.set(clear_id + 1);
        let open_id = ids.get();
        ids.set(open_id + 1);
        let close_button_id = ids.get();
        ids.set(close_button_id + 1);
        let open_label = match self.target {
            ReportTarget::Github { .. } => StringKey::ReportOpenGithub,
            ReportTarget::Support { .. } => StringKey::ReportOpenSupport,
            ReportTarget::None => StringKey::ReportCopy,
        };
        let mut card = div()
            .debug_selector(|| "report-problem-card".into())
            .w(px(560.))
            .flex()
            .flex_col()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.content))
            .p_5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .fs_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.env.t(StringKey::ReportTitle)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "report-problem-close".into())
                            .id(ElementId::Integer(close_id))
                            .cursor_pointer()
                            .px_2()
                            .text_color(rgb(p.text3))
                            .hover(|el| el.text_color(rgb(p.text)))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                            .child("×"),
                    ),
            )
            .child(
                div()
                    .fs_md()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::ReportIntro)),
            )
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(self.env.t(StringKey::ReportDescribe)),
            )
            .child(super::editable(
                input_box(
                    &self.env,
                    self.env.t(StringKey::ReportDescribePlaceholder),
                    &self.description,
                    false,
                    ids,
                ),
                &self.description_input,
                cx,
                |v| &mut v.description,
            ))
            .child(div().fs_xs().text_color(rgb(p.text3)).child(i18n::fmt(
                self.env.language,
                StringKey::ReportPreview,
                &[("n", &self.log.len().to_string())],
            )))
            .child(
                div()
                    .id("report-problem-preview")
                    .debug_selector(|| "report-problem-preview".into())
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.pane))
                    .p_3()
                    .fs_xs()
                    .child(self.report()),
            );
        // Actions.
        let mut actions = div()
            .debug_selector(|| "report-problem-actions".into())
            .mt_2()
            .flex()
            .items_center()
            .gap_2();
        if self.target != ReportTarget::None {
            actions = actions.child(
                div()
                    .debug_selector(|| "report-problem-open".into())
                    .id(ElementId::Integer(open_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(p.accent))
                    .fs_md()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(p.on_accent))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_report(cx);
                    }))
                    .child(self.env.t(open_label)),
            );
        }
        actions = actions
            .child(
                div()
                    .debug_selector(|| "report-problem-copy".into())
                    .id(ElementId::Integer(copy_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .fs_md()
                    .text_color(rgb(p.text2))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy(cx)))
                    .child(self.env.t(StringKey::ReportCopy)),
            )
            .child(
                div()
                    .debug_selector(|| "report-problem-clear".into())
                    .id(ElementId::Integer(clear_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .fs_md()
                    .text_color(rgb(if self.log.is_empty() {
                        p.text3
                    } else {
                        p.danger
                    }))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.clear_log(cx);
                    }))
                    .child(self.env.t(StringKey::ReportClear)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id(ElementId::Integer(close_button_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .fs_md()
                    .text_color(rgb(p.text2))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(self.env.t(StringKey::ReportClose)),
            );
        card = card.child(actions);
        card.when_some(self.status.clone(), |el, status| {
            el.child(
                div()
                    .debug_selector(|| "report-problem-status".into())
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(status),
            )
        })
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
            ReportProblemDialog::new(env, log_with_error(), env_info(), ReportTarget::None, cx)
        });
        cx.run_until_parked();
        view.update(cx, |d, cx| d.open(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("report-problem-scrim").is_some());

        // Focus the description field and type into it.
        let handle = view.read_with(cx, |d, _| d.description_input.clone());
        cx.update(|window, _| window.focus(&handle));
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
            ReportProblemDialog::new(env, log_with_error(), env_info(), ReportTarget::None, cx)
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
                ReportProblemDialog::new(env, log_with_error(), env_info(), target, cx)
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
