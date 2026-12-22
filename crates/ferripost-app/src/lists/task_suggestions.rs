//! The top of the task list: what Ferris suggests, and the scan of older mail
//! for tasks.

use ferripost_core::i18n::{StringKey, fmt, t};
use gpui::{AnyElement, App, Context, SharedString, div, prelude::*, px, relative, rgb};

use super::tasks_list::{TasksList, due_badge};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// A task that Ferris found and nobody has decided on yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub thread_key: String,
    pub title: String,
    pub due: Option<String>,
    pub subject: String,
}

/// How many of the mails are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scan {
    pub done: i64,
    pub total: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SuggestionEvent {
    Scan,
    StopScan,
    /// Show the mail that the suggestion comes from.
    Open(String),
    Accept(String),
    Dismiss(String),
}

impl gpui::EventEmitter<SuggestionEvent> for TasksList {}

impl TasksList {
    /// One line: the button that starts a scan, or how far it is.
    pub(super) fn scan_bar(&self, look: Look, cx: &mut Context<Self>) -> AnyElement {
        let p = look.palette;
        let bar = div()
            .debug_selector(|| "task-scan".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .w_full()
            .px(px(18.))
            .py(px(8.))
            .border_b_1()
            .border_color(rgb(p.border));
        let text = |text: String| {
            div()
                .fs_xs()
                .line_tight()
                .text_color(rgb(p.text3))
                .child(text)
        };
        let Some(scan) = self.scan else {
            return bar
                .child(
                    text(t(self.lang, StringKey::TaskScanNote).to_owned())
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    look.small_outline("task-scan-start", t(self.lang, StringKey::TaskScan))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SuggestionEvent::Scan))),
                )
                .into_any_element();
        };
        let share = if scan.total > 0 {
            (scan.done as f32 / scan.total as f32).clamp(0., 1.)
        } else {
            0.
        };
        let numbers = [("n", scan.done.to_string()), ("m", scan.total.to_string())];
        let progress = fmt(
            self.lang,
            StringKey::TaskScanProgress,
            &numbers.each_ref().map(|(name, n)| (*name, n.as_str())),
        );
        bar.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(text(progress))
                .child(
                    div()
                        .h(px(3.))
                        .w_full()
                        .bg(rgb(p.border))
                        .child(div().h_full().w(relative(share)).bg(rgb(p.accent))),
                ),
        )
        .child(
            look.small_outline("task-scan-stop", t(self.lang, StringKey::TaskScanStop))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SuggestionEvent::StopScan))),
        )
        .into_any_element()
    }

    /// The suggestions, newest first, above the user's own tasks.
    pub(super) fn suggestion_rows(&self, look: Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.suggestions.is_empty() {
            return Vec::new();
        }
        let p = look.palette;
        let heading = |key: StringKey, count: usize| {
            div()
                .flex_none()
                .px(px(21.))
                .pt(px(12.))
                .pb(px(5.))
                .fs_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(p.text3))
                .child(fmt(self.lang, key, &[("n", &count.to_string())]))
                .into_any_element()
        };
        let mut rows = vec![heading(StringKey::TaskSuggestions, self.suggestions.len())];
        rows.extend(
            self.suggestions
                .iter()
                .enumerate()
                .map(|(index, suggestion)| self.suggestion_row(index, suggestion, look, cx)),
        );
        let own = self.visible_rows().len();
        if own > 0 {
            rows.push(heading(StringKey::TaskOwn, own));
        }
        rows
    }

    fn suggestion_row(
        &self,
        index: usize,
        suggestion: &Suggestion,
        look: Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = look.palette;
        let button = |name: &str, label: StringKey, event: SuggestionEvent| {
            let id = SharedString::from(format!("task-suggestion-{name}-{index}"));
            look.small_outline("task-suggestion-button", t(self.lang, label))
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .on_click(cx.listener(move |_, _, _, cx: &mut Context<Self>| {
                    // The buttons do not open the mail.
                    App::stop_propagation(cx);
                    cx.emit(event.clone());
                }))
        };
        let key = &suggestion.thread_key;
        let accept = button(
            "accept",
            StringKey::TaskAccept,
            SuggestionEvent::Accept(key.clone()),
        );
        let dismiss = button(
            "dismiss",
            StringKey::TaskDismiss,
            SuggestionEvent::Dismiss(key.clone()),
        );
        let open = SuggestionEvent::Open(key.clone());
        super::plain_row(format!("task-suggestion-{index}"), false, p)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(open.clone())))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_md()
                            .line_tight()
                            .text_color(rgb(p.text))
                            .child(one_line(suggestion.title.clone())),
                    )
                    .when_some(suggestion.due.as_deref(), |el, due| {
                        el.child(due_badge(self.lang, due, false, &self.now, p))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mt(px(5.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .italic()
                            .fs_xs()
                            .line_tight()
                            .text_color(rgb(p.text3))
                            .child(one_line(fmt(
                                self.lang,
                                StringKey::TaskFrom,
                                &[("src", &suggestion.subject)],
                            ))),
                    )
                    .child(accept)
                    .child(dismiss),
            )
            .into_any_element()
    }
}
