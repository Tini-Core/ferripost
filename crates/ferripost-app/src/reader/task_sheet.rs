//! The task sheet.
//!
//! Task title, due-date badge (Soon | Past | Done | Later), the CalDAV VTODO
//! sync glyph, Complete/Reopen (`Space`) and Open Source Thread (`o`)
//! controls, and the original mail behind the task.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::i18n::{DueWhen, StringKey, due_label};
use gpui::prelude::*;
use gpui::{App, Entity, FontWeight, Window, div, px, rgb};

use crate::reader::ReaderEnv;
use crate::reader::message_box::{MessageData, OriginalMailBody};
use crate::reader::waiting_sheet::hairline;

/// The Complete/Reopen callback: task id plus the new done state.
type ToggleDoneHandler = Rc<dyn Fn(i64, bool, &mut Window, &mut App)>;

/// The Open Source Thread callback, passing the thread key.
type OpenThreadHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The CalDAV VTODO sync state (○ pending, ● in sync, ! conflict; unassigned
/// tasks show nothing).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskSyncState {
    Pending,
    Synced,
    Conflict,
}

impl TaskSyncState {
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::Synced => "●",
            Self::Conflict => "!",
        }
    }

    pub fn label(self, env: &ReaderEnv) -> &'static str {
        match self {
            Self::Pending => env.t(StringKey::TaskSyncPending),
            Self::Synced => env.t(StringKey::TaskSyncSynced),
            Self::Conflict => env.t(StringKey::TaskSyncConflict),
        }
    }
}

/// One task extracted from a mail.
#[derive(Clone, Default)]
pub struct TaskItem {
    pub id: i64,
    pub title: String,
    pub done: bool,
    pub due_date: Option<String>,
    pub sync_state: Option<TaskSyncState>,
    pub source_subject: Option<String>,
    pub thread_key: Option<String>,
    pub source: Option<MessageData>,
    pub loading: bool,
}

/// The due-date badge kind — the renderer's `data-when` values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DueBadge {
    Soon,
    Past,
    Done,
    Later,
}

/// The due badge for a due date: localized words plus its kind.
fn badge_for(env: &ReaderEnv, due: &str, done: bool) -> (DueBadge, String) {
    let label = due_label(env.lang, due, env.now);
    let badge = if done {
        DueBadge::Done
    } else {
        match label.when {
            DueWhen::Soon => DueBadge::Soon,
            DueWhen::Past => DueBadge::Past,
            DueWhen::Later => DueBadge::Later,
        }
    };
    (badge, label.text)
}

/// The due badge for a task. `None` when the task has no due date.
pub fn due_badge(env: &ReaderEnv, item: &TaskItem) -> Option<(DueBadge, String)> {
    item.due_date
        .as_deref()
        .map(|due| badge_for(env, due, item.done))
}

/// Renders a due-date label with its badge color (shared with Ferris rail):
/// accent when soon, danger when past, struck-through faint when done.
pub fn render_due_badge(env: &ReaderEnv, due: &str, done: bool) -> impl IntoElement {
    let (badge, text) = badge_for(env, due, done);
    let p = env.palette();
    let color = match badge {
        DueBadge::Soon => rgb(p.accent),
        DueBadge::Past => rgb(p.danger),
        DueBadge::Done => rgb(p.text3),
        DueBadge::Later => rgb(p.text2),
    };
    div()
        .debug_selector(|| "due-badge".into())
        .flex_none()
        .fs_md()
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .when(badge == DueBadge::Done, |el| el.line_through())
        .child(text)
}

fn sync_glyph(env: &ReaderEnv, state: Option<TaskSyncState>) -> Option<impl IntoElement> {
    let state = state?;
    let p = env.palette();
    let color = match state {
        TaskSyncState::Conflict => rgb(p.accent),
        _ => rgb(p.text3),
    };
    Some(
        div()
            .debug_selector(|| "task-sync-glyph".into())
            .flex_none()
            .fs_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .child(state.glyph()),
    )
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let Some(item) = self.item.clone() else {
            return div()
                .id("task-sheet-empty")
                .debug_selector(|| "task-sheet".into())
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .debug_selector(|| "task-sheet-empty".into())
                        .fs_lg()
                        .text_color(rgb(p.text2))
                        .child(self.env.t(StringKey::TasksEmpty)),
                )
                .child(
                    div()
                        .fs_md()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::TasksEmptySub)),
                );
        };

        let done = item.done;
        let title_color = if done { rgb(p.text3) } else { rgb(p.text) };
        let due_date = item.due_date.clone();
        let glyph = sync_glyph(&self.env, item.sync_state);
        let toggle_label = if done {
            self.env.t(StringKey::SpaceReopen)
        } else {
            self.env.t(StringKey::SpaceDone)
        };
        let id = item.id;
        let thread_key = item.thread_key.clone();
        let on_toggle_done = self.on_toggle_done.clone();
        let on_open_source = self.on_open_source.clone();
        // The renderer splits the source subject on " — " and shows the first
        // two parts (sender — subject).
        let mut source_parts = item.source_subject.as_deref().unwrap_or("").split(" — ");
        let src_from = source_parts.next().unwrap_or("").to_owned();
        let src_rest = source_parts.next().map(str::to_owned);
        let has_source = item.source_subject.is_some();

        div()
            .id("task-sheet")
            .debug_selector(|| "task-sheet".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .max_w(px(680.))
                    .pt_6()
                    .px_7()
                    .pb_7()
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::Task)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "task-sheet-title".into())
                            .mt_1()
                            .fs_xl()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(title_color)
                            .when(done, |el| el.line_through())
                            .child(item.title.clone()),
                    )
                    .child(
                        div()
                            .mt_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(due_date, |el, due| {
                                el.child(render_due_badge(&self.env, &due, done))
                            })
                            .child(
                                div()
                                    .fs_xs()
                                    .text_color(rgb(p.text3))
                                    .child(self.env.t(StringKey::ExtractedAuto)),
                            )
                            .when_some(glyph, |el, glyph| el.child(glyph)),
                    )
                    .child(hairline(p))
                    .when(has_source, |el| {
                        el.child(
                            div()
                                .fs_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(self.env.t(StringKey::Source)),
                        )
                        .child(
                            div()
                                .mt_2()
                                .p_3()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .bg(rgb(p.raised))
                                .child(
                                    div()
                                        .fs_md()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.text))
                                        .child(src_from),
                                )
                                .when_some(src_rest, |el, rest| {
                                    el.child(
                                        div()
                                            .mt_1()
                                            .fs_md()
                                            .italic()
                                            .text_color(rgb(p.text2))
                                            .child(format!("↳ {rest}")),
                                    )
                                })
                                .child(hairline(p))
                                .when_some(self.original.clone(), |el, original| {
                                    el.child(original)
                                }),
                        )
                    })
                    .child(
                        div()
                            .mt_4()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .id("task-toggle-done")
                                    .debug_selector(|| "task-toggle-done".into())
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(p.accent))
                                    .fs_md()
                                    .text_color(rgb(p.on_accent))
                                    .on_click(cx.listener(
                                        move |_, _: &gpui::ClickEvent, window, cx| {
                                            if let Some(callback) = &on_toggle_done {
                                                callback(id, !done, window, cx);
                                            }
                                        },
                                    ))
                                    .child(toggle_label)
                                    .child(
                                        div()
                                            .fs_xs()
                                            .border_1()
                                            .border_color(rgb(p.on_accent))
                                            .rounded_md()
                                            .px_1()
                                            .child(self.env.t(StringKey::SpaceKey)),
                                    ),
                            )
                            .when_some(thread_key, |el, thread_key| {
                                let on_open_source = on_open_source.clone();
                                el.child(
                                    div()
                                        .id("task-open-source")
                                        .debug_selector(|| "task-open-source".into())
                                        .cursor_pointer()
                                        .fs_md()
                                        .text_color(rgb(p.accent))
                                        .underline()
                                        .on_click(cx.listener(
                                            move |_, _: &gpui::ClickEvent, window, cx| {
                                                if let Some(callback) = &on_open_source {
                                                    callback(&thread_key, window, cx);
                                                }
                                            },
                                        ))
                                        .child(self.env.t(StringKey::OpenThread)),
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
            sync_state: Some(TaskSyncState::Synced),
            source_subject: Some("Anna — Proposal".to_owned()),
            thread_key: Some("thread-1".to_owned()),
            source: Some(MessageData::text("the source mail")),
            loading: false,
        }
    }

    #[test]
    fn due_badge_covers_soon_past_done_later() {
        let env = env();
        let mut task = item(false);
        // A fixed past date is always Past (and Done when completed).
        let (badge, _) = due_badge(&env, &task).expect("badge");
        assert_eq!(badge, DueBadge::Past);
        task.done = true;
        let (badge, _) = due_badge(&env, &task).expect("badge");
        assert_eq!(badge, DueBadge::Done);
        task.done = false;
        task.due_date = None;
        assert_eq!(due_badge(&env, &task), None);
        // "Later" for a far-future date.
        task.due_date = Some("2999-01-01".to_owned());
        let (badge, _) = due_badge(&env, &task).expect("badge");
        assert_eq!(badge, DueBadge::Later);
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
