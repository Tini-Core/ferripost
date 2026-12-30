//! Task rows show completion, title, sync status and due date.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use chrono::{DateTime, Local};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, Render, SharedString, Window, div,
    prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{DueWhen, StringKey, due_label, fmt, t};

use crate::keyboard::ToggleTaskDone;
use crate::lists::filter_controls::{
    FilterOption, filter_label, filter_legend, filter_popup, funnel_button,
};
use crate::lists::task_suggestions::{Scan, Suggestion};
use crate::lists::{empty_state, list_header, plain_row};
use crate::theme::{Mode, Palette, Theme};
use crate::ui_kit::Look;
use ferripost_dav::vtodo::TaskSync;

/// One task row.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskRow {
    pub id: u64,
    pub title: String,
    pub done: bool,
    /// The due date as an ISO date (YYYY-MM-DD), when set.
    pub due_date: Option<String>,
    /// The CalDAV sync state (`TaskSyncGlyph`); unassigned tasks show nothing.
    pub sync_state: Option<TaskSync>,
    /// The subject of the mail the task came from.
    pub source_subject: Option<String>,
}

/// The status filter of the tasks list (`showOpenTasks`/`showCompletedTasks`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskFilter {
    All,
    Open,
    Completed,
    None,
}

impl TaskFilter {
    pub fn from_flags(show_open: bool, show_completed: bool) -> Self {
        match (show_open, show_completed) {
            (true, true) => Self::All,
            (true, false) => Self::Open,
            (false, true) => Self::Completed,
            (false, false) => Self::None,
        }
    }

    pub fn flags(self) -> (bool, bool) {
        match self {
            Self::All => (true, true),
            Self::Open => (true, false),
            Self::Completed => (false, true),
            Self::None => (false, false),
        }
    }
}

/// Events the tasks list emits to its host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TasksListEvent {
    /// A row was clicked: select that task.
    Select(i64),
    /// The checkbox was clicked: the task's new done state.
    ToggleDone(i64, bool),
    /// The status filter changed.
    FilterChanged(TaskFilter),
}

/// The word badge of a due date (`DueDate`): plain words, red when past,
/// accent when soon, struck through and faint when done.
pub fn due_badge(
    lang: Language,
    due: &str,
    done: bool,
    now: &DateTime<Local>,
    palette: &Palette,
) -> AnyElement {
    let label = due_label(lang, due, *now);
    let (color, strike) = if done {
        (palette.text3, true)
    } else {
        match label.when {
            DueWhen::Past => (palette.danger, false),
            DueWhen::Soon => (palette.accent, false),
            DueWhen::Later => (palette.text2, false),
        }
    };
    div()
        .debug_selector(|| "due-badge".into())
        .flex_none()
        .fs_sm()
        .line_height(gpui::relative(1.3))
        .font_weight(gpui::FontWeight::MEDIUM)
        .whitespace_nowrap()
        .text_color(rgb(color))
        .when(strike, |el| el.line_through())
        .child(label.text)
        .into_any_element()
}

/// The sync glyph of a task (`TaskSyncGlyph`): ○ pending, ● in sync, !
/// conflict; unassigned tasks show nothing.
pub fn sync_glyph(
    lang: Language,
    state: TaskSync,
    place: impl std::fmt::Display,
    palette: &Palette,
) -> AnyElement {
    let label = t(
        lang,
        match state {
            TaskSync::Pending => StringKey::TaskSyncPending,
            TaskSync::Synced => StringKey::TaskSyncSynced,
            TaskSync::Conflict => StringKey::TaskSyncConflict,
        },
    )
    .to_owned();
    div()
        .id(SharedString::from(format!("task-sync-{place}")))
        .debug_selector(|| "task-sync-glyph".into())
        .flex_none()
        .fs_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(if state == TaskSync::Conflict {
            palette.accent
        } else {
            palette.text3
        }))
        .child(match state {
            TaskSync::Pending => "○",
            TaskSync::Synced => "●",
            TaskSync::Conflict => "!",
        })
        .tooltip(move |_window, cx| {
            cx.new(|_| {
                crate::chrome::sidebar::TooltipLabel::new(
                    label.clone(),
                    crate::chrome::sidebar::TOOLTIP_BG,
                    crate::chrome::sidebar::TOOLTIP_FG,
                )
            })
            .into()
        })
        .into_any_element()
}

/// The tasks list view.
pub struct TasksList {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub rows: Vec<TaskRow>,
    /// What Ferris found and the user has not decided on.
    pub suggestions: Vec<Suggestion>,
    /// The scan of older mail, while one runs.
    pub scan: Option<Scan>,
    pub selected_id: Option<u64>,
    pub show_open: bool,
    pub show_completed: bool,
    /// The clock for the due badges.
    pub now: DateTime<Local>,
    /// Whether the status filter popover is open.
    status_menu_open: bool,
    focus: Option<FocusHandle>,
}

impl gpui::EventEmitter<TasksListEvent> for TasksList {}

impl TasksList {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            rows: Vec::new(),
            suggestions: Vec::new(),
            scan: None,
            selected_id: None,
            show_open: true,
            show_completed: false,
            now: Local::now(),
            status_menu_open: false,
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// The visible rows under the status filter (`visibleTaskRows`).
    pub fn visible_rows(&self) -> Vec<&TaskRow> {
        self.rows
            .iter()
            .filter(|row| {
                if row.done {
                    self.show_completed
                } else {
                    self.show_open
                }
            })
            .collect()
    }

    /// The filter label in the header (`stateLabel`).
    pub fn filter_label(&self) -> &'static str {
        match (self.show_open, self.show_completed) {
            (true, true) => t(self.lang, StringKey::TasksFilterAll),
            (true, false) => t(self.lang, StringKey::TasksFilterOpen),
            (false, true) => t(self.lang, StringKey::TasksFilterCompleted),
            (false, false) => t(self.lang, StringKey::TasksFilterNone),
        }
    }

    /// Select a row and emit the selection.
    fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        self.selected_id = Some(id);
        cx.emit(TasksListEvent::Select(id as i64));
        cx.notify();
    }

    /// Toggle a task's done state (checkbox or key) and emit the new state.
    fn toggle_done(&mut self, id: u64, cx: &mut Context<Self>) {
        let mut new_done = None;
        for row in &mut self.rows {
            if row.id == id {
                row.done = !row.done;
                new_done = Some(row.done);
            }
        }
        if let Some(done) = new_done {
            cx.emit(TasksListEvent::ToggleDone(id as i64, done));
        }
        cx.notify();
    }

    /// Apply a status filter change and emit it.
    fn set_filter(&mut self, show_open: bool, show_completed: bool, cx: &mut Context<Self>) {
        self.show_open = show_open;
        self.show_completed = show_completed;
        cx.emit(TasksListEvent::FilterChanged(TaskFilter::from_flags(
            show_open,
            show_completed,
        )));
        cx.notify();
    }

    fn render_row(&self, row: &TaskRow, palette: &Palette, entity: &Entity<Self>) -> AnyElement {
        let selected = self.selected_id == Some(row.id);
        let id = row.id;
        plain_row(format!("task-row-{id}"), selected, palette)
            .on_click({
                let entity = entity.clone();
                move |_, _, cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| this.select(id, cx));
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    // The checkbox square (`checkbox-square`).
                    .child(
                        div()
                            .id(SharedString::from(format!("task-check-{id}")))
                            .debug_selector(move || format!("task-check-{id}"))
                            .size(px(12.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border(px(1.5))
                            .border_color(rgb(palette.border_strong))
                            .cursor_pointer()
                            .on_click({
                                let entity = entity.clone();
                                move |_, _, cx: &mut App| {
                                    // The checkbox never selects the row.
                                    cx.stop_propagation();
                                    cx.update_entity(&entity, |this, cx| this.toggle_done(id, cx));
                                }
                            })
                            .when(row.done, |el| {
                                el.child(div().size(px(6.)).bg(rgb(palette.text)))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_md()
                            .line_tight()
                            .when(row.done, |el| {
                                el.line_through().text_color(rgb(palette.text3))
                            })
                            .when(!row.done, |el| el.text_color(rgb(palette.text)))
                            .child(one_line(row.title.clone())),
                    )
                    .when_some(row.sync_state, |el, state| {
                        el.child(sync_glyph(self.lang, state, row.id, palette))
                    })
                    .when_some(row.due_date.clone(), |el, due| {
                        el.child(due_badge(self.lang, &due, row.done, &self.now, palette))
                    }),
            )
            .when_some(row.source_subject.clone(), |el, subject| {
                el.child(
                    div()
                        .min_w_0()
                        .mt(px(3.))
                        .pl(px(22.))
                        .italic()
                        .fs_xs()
                        .line_tight()
                        .text_color(rgb(palette.text3))
                        .child(one_line(fmt(
                            self.lang,
                            StringKey::TaskFrom,
                            &[("src", &subject)],
                        ))),
                )
            })
            .into_any_element()
    }

    /// "Status": the current choice and the menu that changes it.
    fn status_filter(&self, look: Look, entity: &Entity<Self>) -> AnyElement {
        let toggle = entity.clone();
        div()
            .relative()
            .flex()
            .items_center()
            .gap(px(5.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .whitespace_nowrap()
            .child(filter_label(
                t(self.lang, StringKey::TasksFilterStatus),
                look,
            ))
            .child(
                div()
                    .text_color(rgb(look.palette.text))
                    .child(self.filter_label()),
            )
            .child(
                funnel_button(
                    "task-status-filter",
                    self.status_menu_open,
                    !(self.show_open && self.show_completed),
                    look,
                )
                .on_click(move |_, _, cx: &mut App| {
                    // The list closes the menu on any click that reaches it.
                    cx.stop_propagation();
                    toggle.update(cx, |this, cx| {
                        this.status_menu_open = !this.status_menu_open;
                        cx.notify();
                    });
                }),
            )
            .when(self.status_menu_open, |el| {
                el.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .top(px(28.))
                            .right_0()
                            .child(self.status_menu(look, entity)),
                    )
                    .with_priority(1),
                )
            })
            .into_any_element()
    }

    /// The status menu: open and completed tasks with their counts.
    fn status_menu(&self, look: Look, entity: &Entity<Self>) -> AnyElement {
        let completed_count = self.rows.iter().filter(|row| row.done).count();
        let option = |id, checked, label, count| FilterOption {
            id,
            checked,
            label: t(self.lang, label),
            note: None,
            count,
            key: None,
        };
        let open = option(
            "task-filter-open",
            self.show_open,
            StringKey::TasksFilterOpen,
            self.rows.len() - completed_count,
        );
        let completed = option(
            "task-filter-completed",
            self.show_completed,
            StringKey::TasksFilterCompleted,
            completed_count,
        );
        let (on_open, on_completed) = (entity.clone(), entity.clone());
        filter_popup("task-status-filter-popover", 212., look)
            .child(filter_legend(
                t(self.lang, StringKey::TasksFilterStatus),
                look,
            ))
            .child(open.render(look, move |cx| {
                on_open.update(cx, |this, cx| {
                    this.set_filter(!this.show_open, this.show_completed, cx);
                });
            }))
            .child(completed.render(look, move |cx| {
                on_completed.update(cx, |this, cx| {
                    this.set_filter(this.show_open, !this.show_completed, cx);
                });
            }))
            .child(
                div()
                    .px(px(10.))
                    .pt(px(7.))
                    .pb(px(8.))
                    .fs_xs()
                    .font_weight(gpui::FontWeight::NORMAL)
                    .whitespace_normal()
                    .text_color(rgb(look.palette.text3))
                    .child(t(self.lang, StringKey::TasksSub)),
            )
            .into_any_element()
    }
}

impl Render for TasksList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let look = Look::new(self.theme, palette);
        let entity = cx.entity();
        let suggestions = self.suggestion_rows(look, cx);
        let scan_bar = self.scan_bar(look, cx);
        let visible = self.visible_rows();
        let open_count = self.rows.iter().filter(|row| !row.done).count();
        let completed_count = self.rows.iter().filter(|row| row.done).count();
        let nothing_selected = !self.show_open && !self.show_completed;
        let only_hidden_completed =
            self.show_open && !self.show_completed && open_count == 0 && completed_count > 0;

        let body: AnyElement = if visible.is_empty() && suggestions.is_empty() {
            let (line, sub) = if nothing_selected {
                (
                    t(self.lang, StringKey::TasksFilterNothing),
                    t(self.lang, StringKey::TasksFilterNothingSub),
                )
            } else if only_hidden_completed {
                (
                    t(self.lang, StringKey::TasksAllDone),
                    t(self.lang, StringKey::TasksAllDoneSub),
                )
            } else {
                (
                    t(self.lang, StringKey::TasksEmpty),
                    t(self.lang, StringKey::TasksEmptySub),
                )
            };
            empty_state(line, sub, palette).into_any_element()
        } else {
            div()
                .id("task-rows")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .children(suggestions)
                .children(
                    visible
                        .iter()
                        .map(|row| self.render_row(row, palette, &entity)),
                )
                .into_any_element()
        };

        div()
            .debug_selector(|| "tasks-list".into())
            .id("tasks-list-view")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .bg(rgb(palette.pane))
            // Outside click dismisses the status popover.
            .on_click(cx.listener(|this, _, _, cx| {
                if this.status_menu_open {
                    this.status_menu_open = false;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.status_menu_open {
                    this.status_menu_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleTaskDone, _, cx| {
                if let Some(id) = this.selected_id {
                    this.toggle_done(id, cx);
                }
            }))
            .child(list_header(
                t(self.lang, StringKey::TasksHead),
                Some(self.status_filter(look, &entity)),
                palette,
            ))
            .child(scan_bar)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px, size};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn task(id: u64, title: &str, done: bool, due: Option<&str>) -> TaskRow {
        TaskRow {
            id,
            title: title.to_owned(),
            done,
            due_date: due.map(str::to_owned),
            sync_state: None,
            source_subject: Some("Regarding the report".to_owned()),
        }
    }

    fn collect(
        view: &Entity<TasksList>,
        cx: &mut gpui::VisualTestContext,
    ) -> (Rc<RefCell<Vec<TasksListEvent>>>, gpui::Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &TasksListEvent, _| {
                captured.borrow_mut().push(*event);
            })
        });
        (events, subscription)
    }

    #[gpui::test]
    fn tasks_list_renders_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut list = TasksList::new(theme, Mode::Light, Language::En).with_focus(cx);
                list.rows = vec![
                    task(1, "Answer Ada", false, Some("2020-01-01")),
                    task(2, "File the invoice", false, None),
                    task(3, "Done task", true, Some("2020-01-01")),
                ];
                list.selected_id = Some(1);
                window.focus(list.focus.as_ref().expect("focus handle"), cx);
                list
            });
            cx.simulate_resize(size(px(1440.), px(900.)));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("tasks-list").is_some(),
                "tasks list must render {theme:?}"
            );
            // Toggling the selected task marks it done.
            cx.dispatch_action(ToggleTaskDone);
            view.read_with(cx, |list, _| {
                assert!(list.rows[0].done);
            });
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn clicking_a_row_selects_and_emits(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                TasksList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = vec![
                task(1, "Answer Ada", false, None),
                task(2, "File", false, None),
            ];
            window.focus(list.focus.as_ref().expect("focus handle"), cx);
            list
        });
        let (events, _subscription) = collect(&view, cx);
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("task-row-2").expect("row 2");
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |list, _| list.selected_id), Some(2));
        assert!(events.borrow().contains(&TasksListEvent::Select(2)));
    }

    #[gpui::test]
    fn clicking_the_checkbox_toggles_without_selecting(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                TasksList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = vec![task(1, "Answer Ada", false, None)];
            window.focus(list.focus.as_ref().expect("focus handle"), cx);
            list
        });
        let (events, _subscription) = collect(&view, cx);
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("task-check-1").expect("checkbox");
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |list, _| list.rows[0].done));
        // The checkbox click never selects the row.
        assert_eq!(view.read_with(cx, |list, _| list.selected_id), None);
        assert!(
            events
                .borrow()
                .contains(&TasksListEvent::ToggleDone(1, true))
        );
    }

    #[gpui::test]
    fn status_filter_popover_changes_the_filter(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                TasksList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = vec![task(1, "Open", false, None), task(2, "Done", true, None)];
            window.focus(list.focus.as_ref().expect("focus handle"), cx);
            list
        });
        let (events, _subscription) = collect(&view, cx);
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("task-status-filter").is_some());
        assert!(cx.debug_bounds("task-status-filter-popover").is_none());

        // Open the popover via the trigger click.
        let trigger = cx.debug_bounds("task-status-filter").expect("trigger");
        cx.simulate_click(trigger.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("task-status-filter-popover").is_some());

        // Completed tasks are hidden until "Completed" is checked.
        let completed = cx
            .debug_bounds("task-filter-completed")
            .expect("completed option");
        cx.simulate_click(completed.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |list, _| {
            assert!(list.show_open);
            assert!(list.show_completed);
            assert_eq!(list.visible_rows().len(), 2);
        });
        assert!(
            events
                .borrow()
                .contains(&TasksListEvent::FilterChanged(TaskFilter::All))
        );
    }

    #[gpui::test]
    fn sync_glyph_renders_for_synced_tasks(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                TasksList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            let mut row = task(1, "Synced task", false, None);
            row.sync_state = Some(TaskSync::Synced);
            list.rows = vec![row];
            window.focus(list.focus.as_ref().expect("focus handle"), cx);
            list
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("task-sync-glyph").is_some());
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }

    #[test]
    fn status_filter_hides_rows() {
        let mut list = TasksList::new(Theme::Ferripost, Mode::Light, Language::En);
        list.rows = vec![task(1, "Open", false, None), task(2, "Done", true, None)];
        assert_eq!(list.visible_rows().len(), 1);
        assert_eq!(
            list.filter_label(),
            t(Language::En, StringKey::TasksFilterOpen)
        );
        list.show_open = false;
        list.show_completed = true;
        assert_eq!(list.visible_rows().len(), 1);
        list.show_completed = false;
        assert!(list.visible_rows().is_empty());
        assert_eq!(
            list.filter_label(),
            t(Language::En, StringKey::TasksFilterNone)
        );
        assert_eq!(TaskFilter::from_flags(true, false), TaskFilter::Open);
        assert_eq!(TaskFilter::Open.flags(), (true, false));
        assert_eq!(TaskFilter::from_flags(false, false), TaskFilter::None);
    }
}
