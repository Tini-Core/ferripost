//! Ferris rail.
//!
//! Collapsible Ferris rail with drafts, tasks, today's agenda, follow-ups and
//! writing style. The shell owns the open state.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Div, ElementId, Entity, FontWeight, SharedString, Window, div, px, rgb};

use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, ferris_when_working};
use crate::lists::tasks_list::due_badge;
use crate::theme::Palette;
use crate::ui_kit::Look;

use crate::calendar_ui::RailAgenda;
use crate::reader::ReaderEnv;
use crate::reader::WindowHandler;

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
    /// An answer, not a new mail.
    pub reply: bool,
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
    /// The list of drafts is unfolded.
    all_drafts: bool,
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
            all_drafts: false,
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

/// A section of the rail. A line separates it from the one above.
pub(crate) fn rail_card(selector: &'static str, first: bool, p: &Palette) -> Div {
    div()
        .debug_selector(move || selector.into())
        .flex_none()
        .px(px(13.))
        .py(px(11.))
        .when(!first, |el| el.border_t_1().border_color(rgb(p.border)))
}

/// The heading of a section with its link to the full view.
pub(crate) fn rail_head(
    title: &'static str,
    link: Option<(&'static str, String, WindowHandler)>,
    p: &Palette,
) -> Div {
    div()
        .flex()
        .items_baseline()
        .line_tight()
        .child(
            div()
                .fs_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.accent))
                .child(title),
        )
        .children(link.map(|(id, label, open)| {
            div().flex_1().flex().justify_end().child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .cursor_pointer()
                    .fs_xs()
                    .text_color(rgb(p.text2))
                    .hover(|el| el.text_color(rgb(p.text)))
                    .on_click(move |_, window, cx| open(window, cx))
                    .child(label),
            )
        }))
}

/// The small filled or outlined button of a rail row.
fn rail_button(
    id: ElementId,
    label: &'static str,
    primary: bool,
    p: &Palette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .fs_xs()
        .line_tight()
        .font_weight(FontWeight::MEDIUM)
        .map(|el| {
            if primary {
                el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
            } else {
                el.border_1()
                    .border_color(rgb(p.border))
                    .text_color(rgb(p.text2))
            }
        })
        .child(label)
}

impl FerrisRail {
    fn header(&self, p: &'static Palette) -> impl IntoElement {
        let toggle = self.on_toggle.clone();
        let look = Look::new(self.env.theme, p);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .line_tight()
            .child(ferris_when_working(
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
                    .fs_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(self.env.t(StringKey::TheFerris)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .fs_xs()
                    .text_color(rgb(p.text2))
                    .child(one_line(self.data.status.label(&self.env))),
            )
            .child(
                look.icon_button("ferris-rail-collapse", IconKind::Right, 14., 24., false)
                    .debug_selector(|| "ferris-rail-collapse".into())
                    .tooltip(tooltip_for(
                        self.env.t(StringKey::RailCollapse).to_owned(),
                        None,
                        self.env.lang,
                    ))
                    .on_click(move |_, window, cx| {
                        if let Some(callback) = &toggle {
                            callback(window, cx);
                        }
                    }),
            )
    }

    fn draft_row(&self, index: usize, draft: &RailDraft, p: &'static Palette) -> Div {
        let env = &self.env;
        let review = self.on_review_draft.clone();
        let delete = self.on_delete_draft.clone();
        let title = if draft.reply {
            StringKey::RailReplyTo
        } else {
            StringKey::RailNewMailTo
        };
        div()
            .mt(px(if index > 0 { 10. } else { 8. }))
            .when(index > 0, |el| {
                el.border_t_1().border_color(rgb(p.border)).pt(px(9.))
            })
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .line_tight()
                    .fs_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(p.text))
                            .child(one_line(env.fmt(title, &[("name", &draft.name)]))),
                    )
                    .child(
                        div()
                            .id(("rail-draft-delete", index))
                            .cursor_pointer()
                            .px(px(4.))
                            .text_color(rgb(p.text2))
                            .hover(|el| el.text_color(rgb(p.text)))
                            .tooltip(tooltip_for(
                                env.t(StringKey::RailDraftDelete).to_owned(),
                                None,
                                env.lang,
                            ))
                            .on_click(move |_, window, cx| {
                                if let Some(callback) = &delete {
                                    callback(index, window, cx);
                                }
                            })
                            .child("×"),
                    ),
            )
            .when(!draft.excerpt.is_empty(), |el| {
                el.child(
                    div()
                        .mt(px(3.))
                        .fs_xs()
                        .line_tight()
                        .italic()
                        .text_color(rgb(p.text2))
                        .child(format!("“{}”", draft.excerpt)),
                )
            })
            .child(
                div().mt(px(8.)).flex().child(
                    rail_button(
                        ("rail-draft-review", index).into(),
                        env.t(StringKey::RailReview),
                        true,
                        p,
                    )
                    .px(px(9.))
                    .py(px(3.))
                    .on_click(move |_, window, cx| {
                        if let Some(callback) = &review {
                            callback(index, window, cx);
                        }
                    }),
                ),
            )
    }

    fn task_row(&self, task: &RailTask, p: &'static Palette) -> Div {
        let id = task.id;
        let complete = self.on_complete_task.clone();
        let env = &self.env;
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(8.))
            .child(
                div()
                    .id(("rail-task-checkbox", id.unsigned_abs()))
                    .flex_none()
                    .size(px(11.))
                    .border(px(1.5))
                    .border_color(rgb(p.border_strong))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if let Some(callback) = &complete {
                            callback(id, window, cx);
                        }
                    }),
            )
            .child(rail_text(task.title.clone(), p))
            .children(
                task.due_date
                    .as_deref()
                    .map(|due| due_badge(env.lang, due, false, &env.now, p)),
            )
    }

    fn waiting_row(&self, index: usize, waiting: &RailWaiting, p: &'static Palette) -> Div {
        let days = if waiting.days_waiting == 0 {
            self.env.t(StringKey::Today).to_owned()
        } else {
            format!("{}d", waiting.days_waiting)
        };
        let nudge = self.on_nudge.clone();
        let (x, y) = if index == 0 { (8., 2.) } else { (7., 1.) };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(4.))
                    .child(rail_text(waiting.to_addr.clone(), p).flex_initial())
                    .child(
                        div()
                            .flex_none()
                            .fs_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.accent))
                            .child(days),
                    ),
            )
            .child(
                rail_button(
                    ("rail-nudge", index).into(),
                    self.env.t(StringKey::NudgeBtn),
                    index == 0,
                    p,
                )
                .px(px(x))
                .py(px(y))
                .on_click(move |_, window, cx| {
                    if let Some(callback) = &nudge {
                        callback(index, window, cx);
                    }
                }),
            )
    }

    fn style_note(&self, p: &'static Palette) -> impl IntoElement {
        let note = [("addr", self.data.voice_note.as_str())];
        div()
            .debug_selector(|| "rail-voice-footer".into())
            .flex_none()
            .px(px(2.))
            .pt(px(9.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .fs_sm()
                    .line_tight()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(self.env.t(StringKey::YourStyle)),
            )
            .child(
                div()
                    .mt(px(4.))
                    .fs_xs()
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(self.env.fmt(StringKey::RailVoiceNote, &note)),
            )
    }
}

/// The main text of a rail row, on one line.
pub(crate) fn rail_text(text: String, p: &Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .fs_sm()
        .line_tight()
        .text_color(rgb(p.text))
        .child(one_line(text))
}

fn small_note(text: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .mt(px(9.))
        .fs_xs()
        .text_color(rgb(p.text3))
        .child(text.into())
}

impl Render for FerrisRail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let env = &self.env;
        let data = &self.data;
        let more_drafts = data.drafts.len().saturating_sub(RAIL_DRAFT_LIMIT);
        let shown_drafts = if self.all_drafts {
            usize::MAX
        } else {
            RAIL_DRAFT_LIMIT
        };
        let count = |key, n: usize| env.fmt(key, &[("n", &n.to_string())]);

        // The rail shows only what needs the user: sections without content
        // stay away.
        let drafts = (!data.drafts.is_empty()).then(|| {
            let rows = data.drafts.iter().take(shown_drafts).enumerate();
            rail_card("rail-drafts", true, p)
                .child(rail_head(env.t(StringKey::RailDrafts), None, p))
                .children(rows.map(|(index, draft)| self.draft_row(index, draft, p)))
                .when(more_drafts > 0, |el| {
                    let label = if self.all_drafts {
                        env.t(StringKey::RailDraftLess).to_owned()
                    } else {
                        count(StringKey::RailDraftMore, more_drafts)
                    };
                    el.child(
                        small_note(label, p)
                            .id("rail-more-drafts")
                            .debug_selector(|| "rail-more-drafts".into())
                            .cursor_pointer()
                            .hover(|el| el.text_color(rgb(p.text)))
                            .on_click(cx.listener(|rail, _, _, cx| {
                                rail.all_drafts = !rail.all_drafts;
                                cx.notify();
                            })),
                    )
                })
        });
        let tasks_link = self.on_open_tasks.clone().map(|open| {
            let label = count(StringKey::RailOpenArrow, data.task_count);
            ("rail-open-tasks", label, open)
        });
        let tasks = rail_card("rail-tasks", data.drafts.is_empty(), p)
            .child(rail_head(env.t(StringKey::RailTasksHead), tasks_link, p))
            .children(data.open_tasks.iter().take(3).map(|t| self.task_row(t, p)));
        let waiting = (!data.waiting.is_empty()).then(|| {
            let link = self.on_open_waiting.clone().map(|open| {
                let label = count(StringKey::RailWaitingArrow, data.waiting_count);
                ("rail-open-waiting", label, open)
            });
            let rows = data.waiting.iter().take(2).enumerate();
            rail_card("rail-waiting", false, p)
                .child(rail_head(env.t(StringKey::RailWaitingHead), link, p))
                .children(rows.map(|(index, waiting)| self.waiting_row(index, waiting, p)))
                .child(small_note(env.t(StringKey::RailNudgeNote), p))
        });

        div()
            .id("ferris-rail")
            .debug_selector(|| "ferris-rail".into())
            .flex_none()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(11.))
            .overflow_y_scroll()
            .border_l_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.rail()))
            .pt(px(14.))
            .px(px(15.))
            .pb(px(12.))
            .child(self.header(p))
            .children(drafts)
            .child(tasks)
            .children(self.rail_agenda.clone())
            .children(waiting)
            // A learned style belongs to an account.
            .when(!data.voice_note.is_empty(), |el| {
                el.child(div().flex_1()).child(self.style_note(p))
            })
    }
}

#[cfg(test)]
mod tests;
