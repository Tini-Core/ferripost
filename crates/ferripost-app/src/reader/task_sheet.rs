//! The task sheet.
//!
//! Task title, due-date badge (Soon | Past | Done | Later), the CalDAV VTODO
//! sync glyph, Complete/Reopen (`Space`) and Open Source Thread (`o`)
//! controls, and the original mail behind the task.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Entity, FontWeight, Window, div, px, rgb};

use crate::lists::tasks_list::{due_badge, sync_glyph};
use crate::overlays::sheet_empty;
use crate::reader::ReaderEnv;
use crate::reader::message_box::{MessageData, OriginalMailBody};
use crate::reader::sheet_parts::{hairline, sheet, sheet_label, sheet_page, sheet_title};
use crate::type_scale::kbd_font;
use crate::ui_kit::{Button, ButtonKind, Look};
use ferripost_dav::vtodo::TaskSync;

/// The Complete/Reopen callback: task id plus the new done state.
type ToggleDoneHandler = Rc<dyn Fn(i64, bool, &mut Window, &mut App)>;

/// The Open Source Thread callback, passing the thread key.
type OpenThreadHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// One task extracted from a mail.
#[derive(Clone, Default)]
pub struct TaskItem {
    pub id: i64,
    pub title: String,
    pub done: bool,
    pub due_date: Option<String>,
    pub sync_state: Option<TaskSync>,
    pub source_subject: Option<String>,
    pub thread_key: Option<String>,
    pub source: Option<MessageData>,
    pub loading: bool,
}

/// The task sheet for one selected task.
pub struct TaskSheet {
    pub(crate) env: ReaderEnv,
    item: Option<TaskItem>,
    original: Option<Entity<OriginalMailBody>>,
    on_toggle_done: Option<ToggleDoneHandler>,
    on_open_source: Option<OpenThreadHandler>,
}

impl TaskSheet {
    pub fn new(env: ReaderEnv, item: Option<TaskItem>, cx: &mut Context<Self>) -> Self {
        let original = item.as_ref().map(|item| {
            cx.new(|cx| OriginalMailBody::new(env.clone(), item.source.as_ref(), item.loading, cx))
        });
        Self {
            env,
            item,
            original,
            on_toggle_done: None,
            on_open_source: None,
        }
    }

    /// `f(id, new_done_state)` — Complete when open, Reopen when done.
    pub fn on_toggle_done(
        mut self,
        f: impl Fn(i64, bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle_done = Some(Rc::new(f));
        self
    }

    /// `f(thread_key)` — open the source thread.
    pub fn on_open_source(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_source = Some(Rc::new(f));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.item.is_none()
    }
}

impl Render for TaskSheet {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let env = &self.env;
        let p = env.palette();
        let Some(item) = &self.item else {
            return sheet("task-sheet").child(
                div()
                    .debug_selector(|| "task-sheet-empty".into())
                    .flex()
                    .flex_1()
                    .child(sheet_empty(
                        env.t(StringKey::TasksEmpty),
                        env.t(StringKey::TasksEmptySub),
                        p,
                    )),
            );
        };
        let (id, done) = (item.id, item.done);
        let toggle = self.on_toggle_done.clone();
        let open_source = self.on_open_source.clone();
        let toggle_label = env.t(if done {
            StringKey::SpaceReopen
        } else {
            StringKey::SpaceDone
        });
        let look = Look::new(env.theme, p);

        sheet("task-sheet").child(
            sheet_page()
                .child(sheet_label(env.t(StringKey::Task), p))
                .child(
                    sheet_title("task-sheet-title", item.title.clone(), p)
                        .mt(px(6.))
                        .when(done, |el| el.line_through().text_color(rgb(p.text3))),
                )
                .child(
                    div()
                        .mt(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .children(
                            item.due_date
                                .as_deref()
                                .map(|due| due_badge(env.lang, due, done, &env.now, p)),
                        )
                        .child(sheet_label(env.t(StringKey::ExtractedAuto), p))
                        .children(
                            item.sync_state
                                .map(|state| sync_glyph(env.lang, state, "sheet", p)),
                        ),
                )
                .child(hairline(p).mt(px(18.)))
                .when_some(item.source_subject.clone(), |el, subject| {
                    el.child(sheet_label(env.t(StringKey::Source), p).mt(px(14.)))
                        .child(
                            div()
                                .mt(px(12.))
                                .fs_md()
                                .line_tight()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .child(subject),
                        )
                        .child(hairline(p).mt(px(10.)).mb(px(10.)))
                        .children(self.original.clone())
                })
                .child(
                    div()
                        .mt(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .child(
                            Button::new(
                                look,
                                ButtonKind::Primary,
                                "task-toggle-done",
                                toggle_label,
                            )
                            .on_click(move |window, cx| {
                                if let Some(callback) = &toggle {
                                    callback(id, !done, window, cx);
                                }
                            })
                            .h(px(32.))
                            .child(
                                div()
                                    .ml(px(5.))
                                    .px(px(5.))
                                    .border_1()
                                    .border_color(gpui::rgba(p.on_accent << 8 | 0x80))
                                    .corner(4.)
                                    .fs_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .font_family(kbd_font(env.theme))
                                    .child(env.t(StringKey::SpaceKey)),
                            ),
                        )
                        .when_some(item.thread_key.clone(), |el, thread_key| {
                            el.child(
                                div()
                                    .id("task-open-source")
                                    .debug_selector(|| "task-open-source".into())
                                    .cursor_pointer()
                                    .fs_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text2))
                                    .hover(|el| el.text_color(rgb(p.text)))
                                    .on_click(move |_, window, cx| {
                                        if let Some(callback) = &open_source {
                                            callback(&thread_key, window, cx);
                                        }
                                    })
                                    .child(env.t(StringKey::OpenThread)),
                            )
                        }),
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

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    fn item(done: bool) -> TaskItem {
        TaskItem {
            id: 42,
            title: "Send the proposal".to_owned(),
            done,
            due_date: Some("2020-01-01".to_owned()),
            sync_state: Some(TaskSync::Synced),
            source_subject: Some("Anna — Proposal".to_owned()),
            thread_key: Some("thread-1".to_owned()),
            source: Some(MessageData::text("the source mail")),
            loading: false,
        }
    }

    #[gpui::test]
    fn task_sheet_renders_title_badge_glyph_source_and_controls(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| TaskSheet::new(env(), Some(item(false)), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("task-sheet").is_some());
        assert!(cx.debug_bounds("task-sheet-title").is_some());
        assert!(cx.debug_bounds("due-badge").is_some());
        assert!(cx.debug_bounds("task-sync-glyph").is_some());
        assert!(cx.debug_bounds("task-toggle-done").is_some());
        assert!(cx.debug_bounds("task-open-source").is_some());
        assert!(cx.debug_bounds("original-mail-body").is_some());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));
    }

    #[gpui::test]
    fn task_sheet_done_state_and_empty_state(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| TaskSheet::new(env(), Some(item(true)), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("task-sheet").is_some());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));

        let (view, cx) = cx.add_window_view(|_, cx| TaskSheet::new(env(), None, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("task-sheet-empty").is_some());
        view.read_with(cx, |view, _| assert!(view.is_empty()));
    }

    #[gpui::test]
    fn task_sheet_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let (view, cx) =
                    cx.add_window_view(|_, cx| TaskSheet::new(env, Some(item(false)), cx));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("task-sheet").is_some(),
                    "{theme:?} {mode:?}"
                );
                view.read_with(cx, |view, _| assert!(!view.is_empty()));
            }
        }
    }
}
