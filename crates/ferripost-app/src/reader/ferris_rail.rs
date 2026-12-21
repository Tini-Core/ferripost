//! Ferris rail.
//!
//! Collapsible Ferris rail with drafts, tasks, today's agenda, follow-ups and
//! writing style. The shell owns the open state.

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Div, ElementId, Entity, FontWeight, SharedString, Window, div, px, rgb};

use crate::calendar_ui::RailAgenda;
use crate::reader::ReaderEnv;
use crate::reader::WindowHandler;
use crate::reader::task_sheet::render_due_badge;

/// A rail callback passing a row index (draft or waiting row).
type RailIndexHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// A rail callback passing a task id.
type RailTaskHandler = Rc<dyn Fn(i64, &mut Window, &mut App)>;

/// The rail is 290px wide, like the renderer's `--rail` column.
pub const RAIL_WIDTH: f32 = 290.;

/// How many drafts the rail shows before "+ n more".
pub const RAIL_DRAFT_LIMIT: usize = 5;

/// Ferris's pose, from composer state and key status (port of
/// `railFerrisPose`): dictation → listen, transcription/draft → scan, no key →
/// asleep, otherwise awake.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FerrisPose {
    #[default]
    Awake,
    Listen,
    Scan,
    Asleep,
}

pub fn rail_ferris_pose(comp_mode: &str, has_key: Option<bool>) -> FerrisPose {
    match comp_mode {
        "listening" => FerrisPose::Listen,
        "transcribing" | "drafting" => FerrisPose::Scan,
        _ if has_key == Some(false) => FerrisPose::Asleep,
        _ => FerrisPose::Awake,
    }
}

/// The status line next to Ferris's name.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FerrisStatus {
    #[default]
    Quiet,
    Listening,
    Drafting,
    AsleepNoKey,
    AsleepLocalOnly,
}

impl FerrisStatus {
    pub fn label(self, env: &ReaderEnv) -> &'static str {
        match self {
            Self::Quiet => env.t(StringKey::FerrisQuiet),
            Self::Listening => env.t(StringKey::FerrisListening),
            Self::Drafting => env.t(StringKey::FerrisDraftingS),
            Self::AsleepNoKey => env.t(StringKey::FerrisAsleepNoKey),
            Self::AsleepLocalOnly => env.t(StringKey::FerrisAsleepLocalOnly),
        }
    }
}

/// One draft awaiting review in the rail.
#[derive(Clone, Debug)]
pub struct RailDraft {
    pub name: String,
    pub excerpt: String,
    pub live: bool,
}

/// One open task in the rail.
#[derive(Clone, Debug)]
pub struct RailTask {
    pub id: i64,
    pub title: String,
    pub due_date: Option<String>,
}

/// One waiting follow-up in the rail.
#[derive(Clone, Debug)]
pub struct RailWaiting {
    pub to_addr: String,
    pub days_waiting: u32,
}

/// Everything the rail displays, assembled by the composition root.
#[derive(Clone, Default)]
pub struct FerrisRailData {
    pub pose: FerrisPose,
    pub status: FerrisStatus,
    pub drafts: Vec<RailDraft>,
    pub open_tasks: Vec<RailTask>,
    /// Total open tasks (for the "n open →" link).
    pub task_count: usize,
    pub waiting: Vec<RailWaiting>,
    /// Total waiting follow-ups (for the "n waiting →" link).
    pub waiting_count: usize,
    /// The account address Ferris writes as.
    pub voice_note: String,
}

/// The collapsible right rail. The agenda slot is an entity owned by the
/// shell and rendered INSIDE the rail's scroll area (between Tasks and
/// Waiting), so it scrolls with the rest of the rail.
pub struct FerrisRail {
    pub(crate) env: ReaderEnv,
    data: FerrisRailData,
    rail_agenda: Option<Entity<RailAgenda>>,
    on_toggle: Option<WindowHandler>,
    on_review_draft: Option<RailIndexHandler>,
    on_delete_draft: Option<RailIndexHandler>,
    on_complete_task: Option<RailTaskHandler>,
    on_nudge: Option<RailIndexHandler>,
    on_open_tasks: Option<WindowHandler>,
    on_open_waiting: Option<WindowHandler>,
}

impl FerrisRail {
    pub fn new(env: ReaderEnv, data: FerrisRailData, _cx: &mut Context<Self>) -> Self {
        Self {
            env,
            data,
            rail_agenda: None,
            on_toggle: None,
            on_review_draft: None,
            on_delete_draft: None,
            on_complete_task: None,
            on_nudge: None,
            on_open_tasks: None,
            on_open_waiting: None,
        }
    }

    /// Attaches the collapse callback (the shell collapses the whole pane).
    pub fn set_on_toggle(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_toggle = Some(Rc::new(f));
    }

    pub fn set_on_review_draft(&mut self, f: impl Fn(usize, &mut Window, &mut App) + 'static) {
        self.on_review_draft = Some(Rc::new(f));
    }

    pub fn set_on_delete_draft(&mut self, f: impl Fn(usize, &mut Window, &mut App) + 'static) {
        self.on_delete_draft = Some(Rc::new(f));
    }

    pub fn set_on_complete_task(&mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) {
        self.on_complete_task = Some(Rc::new(f));
    }

    pub fn set_on_nudge(&mut self, f: impl Fn(usize, &mut Window, &mut App) + 'static) {
        self.on_nudge = Some(Rc::new(f));
    }

    pub fn set_on_open_tasks(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_open_tasks = Some(Rc::new(f));
    }

    pub fn set_on_open_waiting(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_open_waiting = Some(Rc::new(f));
    }

    /// Replaces the displayed data (the composition root refreshes it from
    /// the DB and the live compose buffer).
    pub fn set_data(&mut self, data: FerrisRailData, cx: &mut Context<Self>) {
        self.data = data;
        cx.notify();
    }

    /// The agenda entity rendered inside the rail, if any.
    pub fn rail_agenda(&self) -> Option<&Entity<RailAgenda>> {
        self.rail_agenda.as_ref()
    }

    /// Sets the agenda entity rendered between Tasks and Waiting. A no-op
    /// when the same entity is already set (render-time sync must not
    /// trigger a notify loop).
    pub fn set_rail_agenda(&mut self, agenda: Option<Entity<RailAgenda>>, cx: &mut Context<Self>) {
        if self.rail_agenda == agenda {
            return;
        }
        self.rail_agenda = agenda;
        cx.notify();
    }
}

impl Render for FerrisRail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let data = self.data.clone();
        let env = self.env.clone();
        let on_toggle = self.on_toggle.clone();
        let on_review_draft = self.on_review_draft.clone();
        let on_delete_draft = self.on_delete_draft.clone();
        let on_complete_task = self.on_complete_task.clone();
        let on_nudge = self.on_nudge.clone();
        let on_open_tasks = self.on_open_tasks.clone();
        let on_open_waiting = self.on_open_waiting.clone();

        let status_label = data.status.label(&env);
        let task_count = data.task_count.to_string();
        let waiting_count = data.waiting_count.to_string();
        let more_drafts = data.drafts.len().saturating_sub(RAIL_DRAFT_LIMIT);
        let more_label = env.fmt(StringKey::RailDraftMore, &[("n", &more_drafts.to_string())]);
        let open_tasks_label = env.fmt(StringKey::RailOpenArrow, &[("n", &task_count)]);
        let waiting_label = env.fmt(StringKey::RailWaitingArrow, &[("n", &waiting_count)]);
        let voice_note = env.fmt(StringKey::RailVoiceNote, &[("addr", &data.voice_note)]);

        // Drafts section (hidden when empty — the rail shows only what needs
        // you).
        let drafts_section = (!data.drafts.is_empty()).then(|| {
            let rows: Vec<Div> = data
                .drafts
                .iter()
                .take(RAIL_DRAFT_LIMIT)
                .enumerate()
                .map(|(index, draft)| {
                    let name = env.fmt(StringKey::RailReplyTo, &[("name", &draft.name)]);
                    let on_review = on_review_draft.clone();
                    let on_delete = on_delete_draft.clone();
                    div()
                        .when(index > 0, |el| {
                            el.border_t_1().border_color(rgb(p.border)).pt_2()
                        })
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(p.text))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .id(ElementId::NamedInteger(
                                            SharedString::from("rail-draft-delete"),
                                            index as u64,
                                        ))
                                        .cursor_pointer()
                                        .text_sm()
                                        .text_color(rgb(p.text3))
                                        .on_click(cx.listener(
                                            move |_, _: &gpui::ClickEvent, window, cx| {
                                                if let Some(callback) = &on_delete {
                                                    callback(index, window, cx);
                                                }
                                            },
                                        ))
                                        .child("×"),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .italic()
                                .text_color(rgb(p.text2))
                                .child(format!("“{}”", draft.excerpt)),
                        )
                        .child(
                            div().mt_1().flex().child(
                                div()
                                    .id(ElementId::NamedInteger(
                                        SharedString::from("rail-draft-review"),
                                        index as u64,
                                    ))
                                    .cursor_pointer()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_md()
                                    .bg(rgb(p.accent))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.on_accent))
                                    .on_click(cx.listener(
                                        move |_, _: &gpui::ClickEvent, window, cx| {
                                            if let Some(callback) = &on_review {
                                                callback(index, window, cx);
                                            }
                                        },
                                    ))
                                    .child(env.t(StringKey::RailReview)),
                            ),
                        )
                })
                .collect();
            div()
                .debug_selector(|| "rail-drafts".into())
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(rgb(p.border))
                .pt_3()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.accent))
                        .child(env.t(StringKey::RailDrafts)),
                )
                .children(rows)
                .when(more_drafts > 0, |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(more_label.clone()),
                    )
                })
        });

        // Tasks section.
        let task_rows: Vec<Div> = data
            .open_tasks
            .iter()
            .take(3)
            .map(|task| {
                let id = task.id;
                let on_complete = on_complete_task.clone();
                let due = task.due_date.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(ElementId::NamedInteger(
                                SharedString::from("rail-task-checkbox"),
                                id as u64,
                            ))
                            .flex_none()
                            .w(px(11.))
                            .h(px(11.))
                            .border_1()
                            .border_color(rgb(p.border_strong))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(callback) = &on_complete {
                                    callback(id, window, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(p.text))
                            .child(task.title.clone()),
                    )
                    .when_some(due, |el, due| el.child(render_due_badge(&env, &due, false)))
            })
            .collect();

        // Waiting section.
        let waiting_rows: Vec<Div> = data
            .waiting
            .iter()
            .take(2)
            .enumerate()
            .map(|(index, waiting)| {
                let days = if waiting.days_waiting == 0 {
                    env.t(StringKey::Today).to_owned()
                } else {
                    format!("{}d", waiting.days_waiting)
                };
                let on_nudge_row = on_nudge.clone();
                let primary = index == 0;
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_sm()
                            .text_color(rgb(p.text))
                            .child(waiting.to_addr.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.accent))
                            .child(days),
                    )
                    .child(
                        div()
                            .id(ElementId::NamedInteger(
                                SharedString::from("rail-nudge"),
                                index as u64,
                            ))
                            .flex_none()
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .when(primary, |el| {
                                el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                            })
                            .when(!primary, |el| {
                                el.border_1()
                                    .border_color(rgb(p.border))
                                    .text_color(rgb(p.text3))
                            })
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(callback) = &on_nudge_row {
                                    callback(index, window, cx);
                                }
                            }))
                            .child(env.t(StringKey::NudgeBtn)),
                    )
            })
            .collect();

        div()
            .id("ferris-rail")
            .debug_selector(|| "ferris-rail".into())
            .flex_none()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap_3()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.rail()))
            .pt_3p5()
            .px_4()
            .pb_3()
            // Header: pixel Ferris mascot, name, status, collapse button.
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(crate::icons::ferris_when_working(
                        "ferris-rail-mascot",
                        match self.data.pose {
                            FerrisPose::Awake => crate::icons::FerrisPose::Awake,
                            FerrisPose::Listen => crate::icons::FerrisPose::Listen,
                            FerrisPose::Scan => crate::icons::FerrisPose::Scan,
                            FerrisPose::Asleep => crate::icons::FerrisPose::Asleep,
                        },
                        22.,
                        rgb(p.ferris),
                    ))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(env.t(StringKey::TheFerris)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(status_label),
                    )
                    .child(
                        div()
                            .id("ferris-rail-collapse")
                            .debug_selector(|| "ferris-rail-collapse".into())
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(callback) = &on_toggle {
                                    callback(window, cx);
                                }
                            }))
                            .child("›"),
                    ),
            )
            .when_some(drafts_section, |el, section| el.child(section))
            // Tasks section.
            .child(
                div()
                    .debug_selector(|| "rail-tasks".into())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .pt_3()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.accent))
                                    .child(env.t(StringKey::RailTasksHead)),
                            )
                            .child(
                                div().flex_1().flex().justify_end().child(
                                    div()
                                        .id("rail-open-tasks")
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(rgb(p.text3))
                                        .on_click(cx.listener(
                                            move |_, _: &gpui::ClickEvent, window, cx| {
                                                if let Some(callback) = &on_open_tasks {
                                                    callback(window, cx);
                                                }
                                            },
                                        ))
                                        .child(open_tasks_label.clone()),
                                ),
                            ),
                    )
                    .children(task_rows),
            )
            // The calendar agenda, rendered INSIDE the rail between Tasks
            // and Waiting so it scrolls
            // with the rail instead of being pushed off the bottom.
            .when_some(self.rail_agenda.clone(), |el, agenda| el.child(agenda))
            // Waiting section (hidden when empty).
            .when(!data.waiting.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "rail-waiting".into())
                        .flex()
                        .flex_col()
                        .gap_2()
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .pt_3()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.accent))
                                        .child(env.t(StringKey::RailWaitingHead)),
                                )
                                .child(
                                    div().flex_1().flex().justify_end().child(
                                        div()
                                            .id("rail-open-waiting")
                                            .cursor_pointer()
                                            .text_xs()
                                            .text_color(rgb(p.text3))
                                            .on_click(cx.listener(
                                                move |_, _: &gpui::ClickEvent, window, cx| {
                                                    if let Some(callback) = &on_open_waiting {
                                                        callback(window, cx);
                                                    }
                                                },
                                            ))
                                            .child(waiting_label.clone()),
                                    ),
                                ),
                        )
                        .children(waiting_rows)
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::RailNudgeNote)),
                        ),
                )
            })
            // Only show a learned style when there is an account to attribute it to.
            .when(!data.voice_note.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "rail-voice-footer".into())
                        .mt_auto()
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .pt_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::YourStyle)),
                        )
                        .child(
                            div()
                                .mt_1()
                                .text_xs()
                                .italic()
                                .text_color(rgb(p.text2))
                                .child(voice_note),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests;
