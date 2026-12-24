//! Who is free on the day of the event, and the next time that suits everyone.

use std::collections::HashMap;
use std::rc::Rc;

use chrono::{Days, Local, NaiveDate, TimeZone};
use ferripost_core::AppError;
use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::BusyInterval;
use gpui::prelude::*;
use gpui::{
    App, Context, Div, FontWeight, SharedString, Task, div, pattern_slash, px, relative, rgb, rgba,
};

use super::editor_fields::tint_card;
use super::event_editor::EventEditor;
use super::free_slots::{Stretch, common_free_slot, is_tentative, local_hour, local_time};
use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::reader::ReaderEnv;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

const FIRST_HOUR: u32 = 8;
const LAST_HOUR: u32 = 20;
const LOOK_AHEAD: Days = Days::new(21);

/// Asks when the user and some guests are busy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusyQuery {
    pub account_id: i64,
    pub guests: Vec<String>,
    pub start_utc: i64,
    pub end_utc: i64,
}

/// Guests without information are missing in `guests`.
#[derive(Debug, Clone, Default)]
pub struct BusyTimes {
    pub own: Vec<BusyInterval>,
    pub guests: HashMap<String, Vec<BusyInterval>>,
}

pub type BusyLoader = Rc<dyn Fn(BusyQuery, &App) -> Task<Result<BusyTimes, AppError>>>;

enum Shown {
    Loading(#[allow(dead_code, reason = "dropping the task cancels it")] Task<()>),
    Ready(BusyTimes),
    Failed,
}

/// What the strip shows and what it waits for.
#[derive(Default)]
pub(super) struct Availability {
    loader: Option<BusyLoader>,
    day: Option<(BusyQuery, Shown)>,
    search: Option<Task<()>>,
    note: Option<String>,
}

impl EventEditor {
    pub fn set_busy_loader(&mut self, loader: BusyLoader, cx: &mut Context<Self>) {
        self.availability.loader = Some(loader);
        cx.notify();
    }

    /// Everyone but the user, in lower case. Empty without a calendar account
    /// that could ask.
    fn asked_guests(&self) -> Vec<String> {
        let Some(info) = &self.scheduling_info else {
            return Vec::new();
        };
        self.attendees
            .iter()
            .map(|guest| guest.email.to_lowercase())
            .filter(|email| !info.my_addresses.contains(email))
            .collect()
    }

    fn busy_query(&self, from: NaiveDate, until: NaiveDate) -> Option<BusyQuery> {
        let guests = self.asked_guests();
        (!guests.is_empty() && !self.form.all_day).then_some(())?;
        Some(BusyQuery {
            account_id: self.scheduling_info.as_ref()?.account_id,
            guests,
            start_utc: local_hour(from, 0)?,
            end_utc: local_hour(until, 0)?,
        })
    }

    /// Runs after each change of the editor and asks again when the day or the
    /// guests are different.
    pub(super) fn refresh_availability(&mut self, cx: &mut Context<Self>) {
        let Some(loader) = self.availability.loader.clone() else {
            return;
        };
        let day = self.form.start_date;
        let query = day.succ_opt().and_then(|next| self.busy_query(day, next));
        if self.availability.day.as_ref().map(|(shown, _)| shown) == query.as_ref() {
            return;
        }
        self.availability.day = query.map(|query| {
            let asked = loader(query.clone(), cx);
            let task = cx.spawn(async move |editor, cx| {
                let shown = match asked.await {
                    Ok(times) => Shown::Ready(times),
                    Err(_) => Shown::Failed,
                };
                let _ = editor.update(cx, |editor, cx| {
                    if let Some((_, day)) = &mut editor.availability.day {
                        *day = shown;
                    }
                    cx.notify();
                });
            });
            (query, Shown::Loading(task))
        });
        cx.notify();
    }

    /// Moves the event to the next time at which everyone is free.
    pub(super) fn find_free_slot(&mut self, cx: &mut Context<Self>) {
        let now = Local::now();
        let today = now.date_naive();
        let until = today.checked_add_days(LOOK_AHEAD);
        let query = until.and_then(|until| self.busy_query(today, until));
        let (Some(loader), Some(query), Some((start, end)), None) = (
            self.availability.loader.clone(),
            query,
            self.event_range(),
            &self.availability.search,
        ) else {
            return;
        };
        let guests = query.guests.len();
        let asked = loader(query, cx);
        self.availability.note = None;
        self.availability.search = Some(cx.spawn(async move |editor, cx| {
            let found = asked.await;
            let _ = editor.update(cx, |editor, cx| {
                editor.availability.search = None;
                editor.availability.note = match found {
                    Ok(times) => {
                        let busy = times.guests.values().flatten().chain(&times.own);
                        let slot = common_free_slot(busy, end - start, now.timestamp_millis());
                        match slot.and_then(|slot| Local.timestamp_millis_opt(slot).single()) {
                            Some(slot) => {
                                let time = slot.format("%H:%M").to_string();
                                let form =
                                    super::with_start(&editor.form, slot.date_naive(), &time);
                                editor.set_form(form, cx);
                                let unknown = guests - times.guests.len();
                                let n = unknown.to_string();
                                (unknown > 0)
                                    .then(|| editor.env.fmt(StringKey::CvFbUnknown, &[("n", &n)]))
                            }
                            None => Some(editor.env.t(StringKey::CvFbNone).to_owned()),
                        }
                    }
                    Err(_) => Some(editor.env.t(StringKey::CvFbFailed).to_owned()),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn event_range(&self) -> Option<(i64, i64)> {
        let start = local_time(self.form.start_date, &self.form.start_time)?;
        let end = local_time(self.form.end_date, &self.form.end_time)?;
        (start < end).then_some((start, end))
    }
}

pub(super) fn render_availability_strip(
    editor: &EventEditor,
    look: Look,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    let env = &editor.env;
    let p = look.palette;
    let (_, shown) = editor.availability.day.as_ref()?;
    let day = editor.form.start_date;
    let window = (local_hour(day, FIRST_HOUR)?, local_hour(day, LAST_HOUR)?);
    let event = editor
        .event_range()
        .and_then(|(start, end)| Stretch::of(start, end, window));

    let bar = |busy: Option<&Vec<BusyInterval>>| match (shown, busy) {
        (Shown::Loading(_), _) => note_bar(env, StringKey::CvFbLoading, false),
        (_, None) => note_bar(env, StringKey::CvFbUnavailable, true),
        (_, Some(busy)) => busy_bar(env, busy, event, window),
    };
    let times = match shown {
        Shown::Ready(times) => Some(times),
        Shown::Loading(_) | Shown::Failed => None,
    };
    let own = bar(times.map(|times| &times.own)).debug_selector(|| "fb-own".into());
    let mine = &editor.scheduling_info.as_ref()?.my_addresses;
    let guests = editor.attendees.iter().filter_map(|guest| {
        let email = guest.email.to_lowercase();
        if mine.contains(&email) {
            return None;
        }
        let name = guest.name.as_deref().unwrap_or(&guest.email);
        let bar = bar(times.and_then(|times| times.guests.get(&email)));
        Some(row(
            p,
            name,
            bar.debug_selector(move || format!("fb-{email}")),
        ))
    });
    let blocked = editor.availability.search.is_some() || matches!(shown, Shown::Failed);
    Some(
        div()
            .debug_selector(|| "availability-strip".into())
            .mt(px(10.))
            .child(
                div()
                    .mb(px(5.))
                    .fs_sm()
                    .line_tight()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(env.t(StringKey::CvFbHead)),
            )
            .child(
                tint_card(look)
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(row(p, env.t(StringKey::CvYou), own))
                    .children(guests)
                    .child(row(p, "", axis(p))),
            )
            .child(
                div()
                    .mt(px(6.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(12.))
                    .gap_y(px(4.))
                    .child(
                        look.text_button("fb-next-slot", env.t(StringKey::CvFbNext))
                            .when(blocked, |el| el.opacity(0.5).cursor_default())
                            .when(!blocked, |el| {
                                el.on_click(cx.listener(|editor, _, _, cx| {
                                    editor.find_free_slot(cx);
                                }))
                            }),
                    )
                    .children(editor.availability.note.clone().map(|note| {
                        div()
                            .debug_selector(|| "fb-note".into())
                            .fs_sm()
                            .line_height(relative(1.45))
                            .text_color(rgb(p.text3))
                            .child(note)
                    })),
            ),
    )
}

fn row(p: &Palette, name: &str, content: Div) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .w(px(84.))
                .fs_xs()
                .line_tight()
                .text_color(rgb(p.text))
                .child(one_line(name.to_owned())),
        )
        // Names the row for the tooltip inside.
        .child(
            div()
                .id(SharedString::from(name.to_owned()))
                .flex_1()
                .min_w_0()
                .child(content),
        )
}

fn frame(p: &Palette) -> Div {
    div()
        .relative()
        .h(px(14.))
        .border_1()
        .border_color(rgb(p.border))
}

fn note_bar(env: &ReaderEnv, note: StringKey, striped: bool) -> Div {
    let p = env.palette();
    let stripes = pattern_slash(rgba((p.border << 8) | 0xb3).into(), 1., 4.);
    frame(p)
        .map(|el| match striped {
            true => el.bg(stripes),
            false => el.bg(rgb(p.content)),
        })
        .flex()
        .items_center()
        .px(px(6.))
        .fs_xs()
        .line_tight()
        .text_color(rgb(p.text2))
        .child(one_line(env.t(note).to_owned()))
}

fn busy_bar(
    env: &ReaderEnv,
    busy: &[BusyInterval],
    event: Option<Stretch>,
    window: (i64, i64),
) -> Div {
    let p = env.palette();
    let stretches: Vec<_> = busy
        .iter()
        .filter_map(|busy| {
            let stretch = Stretch::of(busy.start_utc, busy.end_utc, window)?;
            Some((stretch, is_tentative(busy)))
        })
        .collect();
    let place = |stretch: Stretch| {
        div()
            .absolute()
            .left(relative(stretch.from))
            .w(relative(stretch.to - stretch.from))
    };
    frame(p)
        .bg(rgb(p.content))
        .children([0.25, 0.5, 0.75].map(|at| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(at))
                .w(px(1.))
                .bg(rgb(p.border))
        }))
        .children(stretches.iter().map(|(stretch, tentative)| {
            let fill = place(*stretch).top_0().bottom_0();
            if *tentative {
                fill.bg(pattern_slash(rgba((p.text2 << 8) | 0xb3).into(), 2., 2.))
            } else {
                fill.bg(rgba((p.text2 << 8) | 0x8c))
            }
        }))
        .children(event.map(|event| {
            let clash = stretches.iter().any(|(busy, _)| busy.overlaps(event));
            let (line, fill) = if clash {
                (p.accent, (p.accent << 8) | 0x24)
            } else {
                (p.border_strong, (p.text << 8) | 0x14)
            };
            place(event)
                .top(px(-2.))
                .bottom(px(-2.))
                .border(px(1.5))
                .border_color(rgb(line))
                .bg(rgba(fill))
                .id("fb-event")
                .tooltip(tooltip_for(
                    env.t(StringKey::CvFbThisEvent).to_owned(),
                    None,
                    env.lang,
                ))
        }))
}

/// The hours below the bars.
fn axis(p: &Palette) -> Div {
    div()
        .flex()
        .justify_between()
        .h(px(10.))
        .fs_xs()
        .line_height(px(10.))
        .text_color(rgb(p.text3))
        .children(["08", "12", "16", "20"])
}
