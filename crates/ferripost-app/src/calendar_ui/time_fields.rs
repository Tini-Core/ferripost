//! The fields that the small form and the full editor of an event share:
//! all day, start, end, time zone and calendar.

use chrono::{Datelike as _, NaiveDate};
use ferripost_core::Language;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FocusHandle, FontWeight, SharedString, Window, div, px, rgb};

use super::rrule::{MAX_INTERVAL, RecurrenceEnd};
use super::types::{CalendarSummary, EventForm};
use super::{with_all_day, with_start};
use crate::reader::ReaderEnv;
use crate::select::Select;
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::{ListenerAction as _, Look};

/// A view with an event form in it.
pub trait FormView: Sized + 'static {
    fn parts(&mut self) -> (&mut EventForm, &mut FormFields);
}

/// The fields that take only complete values.
#[derive(Clone, Copy)]
pub enum Typed {
    StartDay,
    EndDay,
    StartTime,
    EndTime,
    /// The last day of a series.
    Until,
    Interval,
    Count,
}

/// What the fields need besides the form itself.
pub struct FormFields {
    focus: [FocusHandle; 7],
    /// What stands in a field while it is being typed. The form only ever gets
    /// complete values.
    drafts: [Option<String>; 7],
    zone_shown: bool,
    open_menu: Option<SharedString>,
}

impl FormFields {
    pub fn new<V: 'static>(cx: &mut Context<V>) -> Self {
        Self {
            focus: std::array::from_fn(|_| cx.focus_handle()),
            drafts: Default::default(),
            zone_shown: false,
            open_menu: None,
        }
    }

    /// Leaving a field drops what was not a day or time.
    pub fn drop_left_drafts(&mut self, window: &Window) {
        for (draft, focus) in self.drafts.iter_mut().zip(&self.focus) {
            if !focus.is_focused(window) {
                *draft = None;
            }
        }
    }

    pub fn clear_drafts(&mut self) {
        self.drafts = Default::default();
    }

    pub fn close_menu(&mut self) -> bool {
        self.open_menu.take().is_some()
    }

    pub fn is_menu_open(&self, id: &str) -> bool {
        self.open_menu.as_ref().is_some_and(|open| open == id)
    }

    pub fn set_menu(&mut self, id: Option<SharedString>) {
        self.open_menu = id;
    }

    fn typed(&mut self, form: &mut EventForm, field: Typed, text: &str) {
        self.drafts[field as usize] = Some(text.to_owned());
        let day = parse_day_input(text);
        let time = parse_time_input(text);
        let number = text.trim().parse::<u32>().ok();
        let number = number.map(|n| n.clamp(1, MAX_INTERVAL));
        match field {
            Typed::StartDay => {
                if let Some(day) = day {
                    *form = with_start(form, day, &form.start_time);
                }
            }
            Typed::StartTime => {
                if let Some(time) = time {
                    *form = with_start(form, form.start_date, &time);
                }
            }
            Typed::EndDay => form.end_date = day.unwrap_or(form.end_date),
            Typed::EndTime => {
                if let Some(time) = time {
                    form.end_time = time;
                }
            }
            Typed::Until => {
                if let Some(day) = day {
                    form.rec.end = RecurrenceEnd::Until(day);
                }
            }
            Typed::Interval => form.rec.interval = number.unwrap_or(form.rec.interval),
            Typed::Count => {
                if let Some(number) = number {
                    form.rec.end = RecurrenceEnd::Count(number);
                }
            }
        }
    }
}

/// A field for a day, a time or a number.
pub fn typed_input<V: FormView>(
    field: Typed,
    value: String,
    enabled: bool,
    fields: &FormFields,
    p: &'static Palette,
    cx: &Context<V>,
) -> Div {
    let i = field as usize;
    let shown = fields.drafts[i].clone().unwrap_or(value);
    let day = matches!(field, Typed::StartDay | Typed::EndDay | Typed::Until);
    div()
        .debug_selector(move || format!("event-typed-{i}"))
        .map(|el| {
            if day {
                el.flex_1().min_w_0()
            } else {
                el.flex_none().w(px(68.))
            }
        })
        .map(|el| {
            if !enabled {
                return el.child(super::input_div(&shown, "", p));
            }
            el.child(
                TextField::bound(
                    &fields.focus[i],
                    &shown,
                    p,
                    cx,
                    move |view: &mut V, text, _| {
                        let (form, fields) = view.parts();
                        fields.typed(form, field, text);
                    },
                )
                .max_chars(if day { 10 } else { 5 })
                .compact(),
            )
        })
}

/// `2026-07-05`, `5.7.2026` or `5/7/2026`.
pub fn parse_day_input(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    let day = text.parse::<NaiveDate>().ok().or_else(|| {
        let mut parts = text.split(['.', '/']).map(str::trim);
        let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
    })?;
    // Typing the year passes through 2, 20 and 202.
    (1000..=9999).contains(&day.year()).then_some(day)
}

pub fn day_input(lang: Language, day: NaiveDate) -> String {
    let format = match lang {
        Language::De => "%d.%m.%Y",
        Language::En => "%d/%m/%Y",
    };
    day.format(format).to_string()
}

/// `9`, `930`, `9.30` or `09:30`, as `09:30`.
pub fn parse_time_input(text: &str) -> Option<String> {
    let text = text.trim();
    let (hour, minute) = match text.split_once([':', '.']) {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute),
        Some(_) => return None,
        None if text.is_ascii() && text.len() > 2 => text.split_at(text.len() - 2),
        None => (text, "00"),
    };
    let digits = |s: &str| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour) || !digits(minute) {
        return None;
    }
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then(|| format!("{hour:02}:{minute:02}"))
}

/// A select of the form. `pick` gets the position of the choice.
#[allow(clippy::too_many_arguments)]
pub fn form_select<V: FormView>(
    id: &'static str,
    options: Vec<SharedString>,
    chosen: Option<usize>,
    enabled: bool,
    look: Look,
    fields: &FormFields,
    cx: &Context<V>,
    pick: impl Fn(&mut EventForm, usize) + 'static,
) -> Select {
    let (toggled, picked) = (cx.weak_entity(), cx.weak_entity());
    Select::new(id, look, options)
        .chosen(chosen)
        .enabled(enabled)
        .open(enabled && fields.is_menu_open(id))
        .on_toggle(move |open, _, cx| {
            let _ = toggled.update(cx, |view, cx| {
                view.parts().1.set_menu(open.then(|| id.into()));
                cx.notify();
            });
        })
        .on_pick(move |i, _, cx| {
            let _ = picked.update(cx, |view, cx| {
                let (form, fields) = view.parts();
                pick(form, i);
                fields.set_menu(None);
                cx.notify();
            });
        })
}

/// The writable calendars, or the fixed one of an existing event.
pub fn calendar_select<V: FormView>(
    calendars: &[CalendarSummary],
    fixed: bool,
    form: &EventForm,
    fields: &FormFields,
    look: Look,
    cx: &Context<V>,
) -> Select {
    let shown: Vec<&CalendarSummary> = calendars
        .iter()
        .filter(|c| {
            if fixed {
                Some(c.id) == form.calendar_id
            } else {
                !c.read_only && c.holds_events()
            }
        })
        .collect();
    let ids: Vec<i64> = shown.iter().map(|c| c.id).collect();
    form_select(
        "event-calendar",
        shown
            .iter()
            .map(|c| c.display_name.clone().into())
            .collect(),
        ids.iter().position(|id| Some(*id) == form.calendar_id),
        !fixed,
        look,
        fields,
        cx,
        move |form, i| form.calendar_id = Some(ids[i]),
    )
}

pub fn time_fields<V: FormView>(
    env: &ReaderEnv,
    form: &EventForm,
    fields: &FormFields,
    enabled: bool,
    cx: &mut Context<V>,
) -> Div {
    let look = Look::new(env.theme, env.palette());
    let p = look.palette;
    let label = |key: StringKey| {
        div()
            .flex_none()
            .w(px(38.))
            .fs_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(p.text2))
            .child(env.t(key))
    };
    let row = |key, days: (Typed, NaiveDate), times: (Typed, &str), cx: &mut Context<V>| {
        let day = day_input(env.lang, days.1);
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(label(key))
            .child(typed_input(days.0, day, enabled, fields, p, cx))
            .when(!form.all_day, |el| {
                let time = times.1.to_owned();
                el.child(typed_input(times.0, time, enabled, fields, p, cx))
            })
    };
    let system = iana_time_zone::get_timezone().ok();
    let zone_visible = !form.all_day && (fields.zone_shown || form.tzid != system);

    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .id("event-all-day")
                .debug_selector(|| "event-all-day".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .fs_xs()
                .when(enabled, |el| {
                    el.cursor_pointer().on_click(cx.listener(|view, _, _, cx| {
                        let (form, _) = view.parts();
                        *form = with_all_day(form, !form.all_day);
                        cx.notify();
                    }))
                })
                .child(look.check_box(form.all_day))
                .child(env.t(StringKey::CvAllDay)),
        )
        .child(row(
            StringKey::CvFrom,
            (Typed::StartDay, form.start_date),
            (Typed::StartTime, &form.start_time),
            cx,
        ))
        .child(row(
            StringKey::CvTo,
            (Typed::EndDay, form.end_date),
            (Typed::EndTime, &form.end_time),
            cx,
        ))
        .when(!form.all_day && !zone_visible, |el| {
            el.child(
                div().flex().child(
                    look.text_button("event-zone-show", env.t(StringKey::CvTimezoneShow))
                        .on_click({
                            let show = cx.listener_action(|view: &mut V, _| {
                                view.parts().1.zone_shown = true;
                            });
                            move |_, window, cx| show(window, cx)
                        }),
                ),
            )
        })
        .when(zone_visible, |el| {
            // The list is long, so it is only read once it is open.
            let mut zones = if fields.is_menu_open("event-zone") {
                ferripost_dav::calendar::time_zone_names()
            } else {
                Vec::new()
            };
            zones.extend(
                form.tzid
                    .clone()
                    .into_iter()
                    .chain(system)
                    .chain(["UTC".to_owned()]),
            );
            zones.sort();
            zones.dedup();
            let chosen = match &form.tzid {
                Some(zone) => zones.iter().position(|z| z == zone).map(|i| i + 1),
                None => Some(0),
            };
            let options = std::iter::once(env.t(StringKey::CvTimezoneFloating).to_owned())
                .chain(zones.iter().cloned())
                .map(SharedString::from)
                .collect();
            let zone_label = div()
                .flex_none()
                .fs_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::CvTimezone));
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(zone_label)
                    .child(form_select(
                        "event-zone",
                        options,
                        chosen,
                        enabled,
                        look,
                        fields,
                        cx,
                        move |form, i| {
                            form.tzid = i.checked_sub(1).map(|i| zones[i].clone());
                        },
                    )),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_can_be_typed_the_short_way() {
        for (typed, time) in [
            ("9", Some("09:00")),
            ("930", Some("09:30")),
            ("9.30", Some("09:30")),
            ("23:59", Some("23:59")),
            ("0005", Some("00:05")),
            ("24", None),
            ("9:3", None),
            ("9:60", None),
            ("ab", None),
            ("", None),
            ("12345", None),
        ] {
            assert_eq!(parse_time_input(typed).as_deref(), time, "{typed}");
        }
    }

    #[test]
    fn days_count_once_their_year_is_complete() {
        let day = NaiveDate::from_ymd_opt(2026, 7, 5);
        for typed in ["2026-07-05", "5.7.2026", "05/07/2026"] {
            assert_eq!(parse_day_input(typed), day, "{typed}");
        }
        for typed in ["5.7.202", "5.7.", "31.2.2026", "5.7.2026.1", ""] {
            assert_eq!(parse_day_input(typed), None, "{typed}");
        }
        for lang in [Language::De, Language::En] {
            assert_eq!(parse_day_input(&day_input(lang, day.expect("valid"))), day);
        }
    }
}
