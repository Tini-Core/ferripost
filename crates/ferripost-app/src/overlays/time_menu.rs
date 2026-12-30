//! Asks for a day and a time in the future: a few suggestions and two fields.

use chrono::{Datelike as _, NaiveDate, Weekday};
use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{Language, now_ms};
use ferripost_dav::calendar::{Wall, Zone};
use gpui::prelude::*;
use gpui::{Context, FocusHandle, FontWeight, SharedString, Window, div, px, rgb};

use crate::calendar_ui::{add_days, day_and_time, day_input, parse_day_input, parse_time_input};
use crate::keyboard::EscapeCascade;
use crate::one_line::one_line;
use crate::overlays::card::{card, footer, group_label, option_row, scrim};
use crate::text_edit::{TextField, is_typing};
use crate::theme::{Mode, Theme};
use crate::type_scale::TypeScale as _;
use crate::ui_kit::{Button, ButtonKind, Look};

const MORNING: u32 = 8;
const AFTERNOON: u32 = 13;
const EVENING: u32 = 18;
/// A suggestion closer than this is no use.
const LEAST_AHEAD_MS: i64 = 3_600_000;

/// The suggested times after `now_ms` in `zone`, soonest first.
fn suggestions(now_ms: i64, zone: &Zone) -> Vec<(StringKey, i64)> {
    let Some(today) = day_of(zone.utc_to_wall(now_ms)) else {
        return Vec::new();
    };
    let tomorrow = add_days(today, 1);
    let to_monday = 7 - i64::from(today.weekday().num_days_from_monday());
    let mut times = vec![
        (StringKey::TimeThisMorning, today, MORNING),
        (StringKey::TimeThisEvening, today, EVENING),
        (StringKey::TimeTomorrowMorning, tomorrow, MORNING),
        (StringKey::TimeTomorrowAfternoon, tomorrow, AFTERNOON),
    ];
    if today.weekday() != Weekday::Sun {
        let monday = add_days(today, to_monday);
        times.push((StringKey::TimeMondayMorning, monday, MORNING));
    }
    times
        .into_iter()
        .filter_map(|(label, day, hour)| Some((label, at(zone, day, hour, 0)?)))
        .filter(|(_, at)| at - now_ms >= LEAST_AHEAD_MS)
        .collect()
}

fn day_of(wall: Wall) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(
        i32::from(wall.y),
        u32::from(wall.m.unsigned_abs()),
        u32::from(wall.d.unsigned_abs()),
    )
}

/// The instant of a time on the clock. One that the clock change skips means
/// the hour after it.
fn at(zone: &Zone, day: NaiveDate, hour: u32, minute: u32) -> Option<i64> {
    Some(zone.wall_to_utc_ms(Wall::new(
        i16::try_from(day.year()).ok()?,
        i8::try_from(day.month()).ok()?,
        i8::try_from(day.day()).ok()?,
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        0,
    )))
}

/// The instant that stands in the two fields.
fn typed_time(day: &str, time: &str, zone: &Zone) -> Option<i64> {
    let time = parse_time_input(time)?;
    let (hour, minute) = time.split_once(':')?;
    at(
        zone,
        parse_day_input(day)?,
        hour.parse().ok()?,
        minute.parse().ok()?,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeMenuEvent {
    /// Always in the future, in milliseconds since 1970.
    Pick(i64),
    Close,
}

pub struct TimeMenu {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    title: StringKey,
    /// What has to be known about the choice.
    note: Option<StringKey>,
    subject: String,
    options: Vec<(StringKey, i64)>,
    selected: usize,
    day: String,
    time: String,
    focus: FocusHandle,
    day_focus: FocusHandle,
    time_focus: FocusHandle,
}

impl gpui::EventEmitter<TimeMenuEvent> for TimeMenu {}

impl TimeMenu {
    pub fn new(theme: Theme, mode: Mode, lang: Language, cx: &mut Context<Self>) -> Self {
        Self {
            theme,
            mode,
            lang,
            title: StringKey::TimeOther,
            note: None,
            subject: String::new(),
            options: Vec::new(),
            selected: 0,
            day: String::new(),
            time: String::new(),
            focus: cx.focus_handle(),
            day_focus: cx.focus_handle(),
            time_focus: cx.focus_handle(),
        }
    }

    /// Starts anew for another question.
    pub fn open(
        &mut self,
        title: StringKey,
        note: Option<StringKey>,
        subject: String,
        cx: &mut Context<Self>,
    ) {
        self.title = title;
        self.note = note;
        self.subject = subject;
        self.selected = 0;
        self.suggest(now_ms());
        let zone = Zone::system();
        let day = day_of(zone.utc_to_wall(now_ms())).map(|today| add_days(today, 1));
        self.day = day.map(|day| day_input(self.lang, day)).unwrap_or_default();
        self.time = format!("{MORNING:02}:00");
        cx.notify();
    }

    fn suggest(&mut self, now_ms: i64) {
        self.options = suggestions(now_ms, &Zone::system());
        self.selected = self.selected.min(self.options.len().saturating_sub(1));
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The menu may have been open for a while, so a time can have passed.
    fn pick(&mut self, at: Option<i64>, cx: &mut Context<Self>) {
        let now = now_ms();
        match at.filter(|at| *at > now) {
            Some(at) => cx.emit(TimeMenuEvent::Pick(at)),
            None => self.suggest(now),
        }
        cx.notify();
    }

    fn typed(&self) -> Option<i64> {
        typed_time(&self.day, &self.time, &Zone::system())
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let typing = is_typing(window, cx);
        let key = event.keystroke.key.as_str();
        match key {
            "up" if typing => window.focus(&self.focus, cx),
            "up" => self.selected = self.selected.saturating_sub(1),
            "down" if typing => {}
            "down" if self.selected + 1 < self.options.len() => self.selected += 1,
            "down" => window.focus(&self.day_focus, cx),
            "tab" if self.day_focus.is_focused(window) => window.focus(&self.time_focus, cx),
            "tab" => window.focus(&self.day_focus, cx),
            // A held key belongs to whatever opened the menu.
            "enter" if event.is_held => {}
            "enter" if typing => self.pick(self.typed(), cx),
            "enter" => self.pick(self.options.get(self.selected).map(|(_, at)| *at), cx),
            _ => {
                let number = key.parse::<usize>().ok().filter(|_| !typing);
                let option = number.and_then(|n| self.options.get(n.checked_sub(1)?));
                let Some((_, at)) = option.copied() else {
                    return;
                };
                self.pick(Some(at), cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn other_time(&self, look: Look, cx: &mut Context<Self>) -> impl IntoElement {
        let p = look.palette;
        let typed = self.typed();
        let ahead = typed.is_some_and(|at| at > now_ms());
        let field = |focus, value, set: fn(&mut Self, &str)| {
            TextField::bound(focus, value, p, cx, move |menu: &mut Self, text, _| {
                set(menu, text);
            })
            .compact()
        };
        let view = cx.weak_entity();
        // Says what was understood, or why it can't be chosen.
        let understood = match typed {
            Some(at) if ahead => day_and_time(self.lang, at),
            Some(_) => t(self.lang, StringKey::TimePassed).to_owned(),
            None => t(self.lang, StringKey::TimeIncomplete).to_owned(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(group_label(t(self.lang, StringKey::TimeOther), look))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .debug_selector(|| "time-day".into())
                            .flex_1()
                            .min_w_0()
                            .child(
                                field(&self.day_focus, &self.day, |menu, text| {
                                    menu.day = text.to_owned();
                                })
                                .max_chars(10),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(|| "time-hour".into())
                            .w(px(68.))
                            .child(
                                field(&self.time_focus, &self.time, |menu, text| {
                                    menu.time = text.to_owned();
                                })
                                .max_chars(5),
                            ),
                    )
                    .child(
                        Button::new(
                            look,
                            ButtonKind::Primary,
                            "time-choose",
                            t(self.lang, StringKey::TimeChoose),
                        )
                        .dialog()
                        .enabled(ahead)
                        .on_click(move |_, cx| {
                            let _ = view.update(cx, |menu, cx| menu.pick(menu.typed(), cx));
                        }),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "time-understood".into())
                    .fs_xs()
                    .text_color(rgb(if ahead { p.text2 } else { p.accent }))
                    .child(understood),
            )
    }
}

impl Render for TimeMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::new(self.theme, self.theme.palette(self.mode));
        let p = look.palette;
        let subject = if self.subject.trim().is_empty() {
            t(self.lang, StringKey::NoSubject).to_owned()
        } else {
            self.subject.clone()
        };
        let head = div()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(px(16.))
            .pb(px(9.))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                group_label(t(self.lang, self.title), look)
                    .fs_sm()
                    .text_color(rgb(p.accent)),
            )
            .child(
                div()
                    .min_w_0()
                    .fs_md()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(one_line(subject)),
            )
            .when_some(self.note, |el, note| {
                el.child(
                    div()
                        .fs_xs()
                        .text_color(rgb(p.text2))
                        .child(t(self.lang, note)),
                )
            });
        let rows: Vec<_> = self
            .options
            .iter()
            .enumerate()
            .map(|(index, &(label, at))| {
                let number = (index + 1).to_string();
                let id = format!("time-{number}");
                let selector = id.clone();
                option_row(index == self.selected, look)
                    .id(SharedString::from(id))
                    .debug_selector(move || selector)
                    .pl(px(14.))
                    .on_click(cx.listener(move |menu, _, _, cx| menu.pick(Some(at), cx)))
                    .child(div().flex_1().min_w_0().child(t(self.lang, label)))
                    .child(
                        div()
                            .flex_none()
                            .fs_sm()
                            .text_color(rgb(p.text2))
                            .child(day_and_time(self.lang, at)),
                    )
                    .child(look.kbd(number))
            })
            .collect();
        scrim("time-menu", 128.)
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &EscapeCascade, _, cx| {
                cx.emit(TimeMenuEvent::Close);
                // Let the shell resolve its own escape cascade too.
                cx.propagate();
            }))
            .on_key_down(cx.listener(Self::key))
            .child(
                card("time-card", 420., look)
                    .overflow_hidden()
                    .child(head)
                    .children(rows)
                    .child(self.other_time(look, cx))
                    .child(
                        footer(look)
                            .child(t(self.lang, StringKey::PalChoose))
                            .child(t(self.lang, StringKey::OverrideFooterClose)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Entity, TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::calendar_ui::hhmm;

    fn berlin() -> Zone {
        Zone::iana("Europe/Berlin").expect("zone")
    }

    fn ms(text: &str) -> i64 {
        let time = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").expect("time");
        let (hour, minute) = (time.format("%H").to_string(), time.format("%M").to_string());
        at(
            &berlin(),
            time.date(),
            hour.parse().expect("hour"),
            minute.parse().expect("minute"),
        )
        .expect("instant")
    }

    #[test]
    fn suggestions_fit_the_time_of_day_and_the_day_of_the_week() {
        use StringKey::{
            TimeMondayMorning as Monday, TimeThisEvening as Evening, TimeThisMorning as Morning,
            TimeTomorrowAfternoon as Afternoon, TimeTomorrowMorning as Tomorrow,
        };
        for (now, expected) in [
            // A Friday.
            (
                "2026-12-25 05:00",
                vec![
                    (Morning, "2026-12-25 08:00"),
                    (Evening, "2026-12-25 18:00"),
                    (Tomorrow, "2026-12-26 08:00"),
                    (Afternoon, "2026-12-26 13:00"),
                    (Monday, "2026-12-28 08:00"),
                ],
            ),
            (
                "2026-12-25 17:01",
                vec![
                    (Tomorrow, "2026-12-26 08:00"),
                    (Afternoon, "2026-12-26 13:00"),
                    (Monday, "2026-12-28 08:00"),
                ],
            ),
            // On Sunday "tomorrow" is Monday already.
            (
                "2026-12-27 12:00",
                vec![
                    (Evening, "2026-12-27 18:00"),
                    (Tomorrow, "2026-12-28 08:00"),
                    (Afternoon, "2026-12-28 13:00"),
                ],
            ),
            // On Monday it is the next one.
            (
                "2026-12-28 20:00",
                vec![
                    (Tomorrow, "2026-12-29 08:00"),
                    (Afternoon, "2026-12-29 13:00"),
                    (Monday, "2027-01-04 08:00"),
                ],
            ),
        ] {
            let expected: Vec<_> = expected.into_iter().map(|(k, at)| (k, ms(at))).collect();
            assert_eq!(suggestions(ms(now), &berlin()), expected, "{now}");
        }
    }

    #[test]
    fn eight_o_clock_stays_eight_o_clock_when_the_clocks_change() {
        for (now, hours) in [("2026-03-28 20:00", 11), ("2026-10-24 20:00", 13)] {
            let next = suggestions(ms(now), &berlin())[0];
            assert_eq!(next.0, StringKey::TimeTomorrowMorning);
            assert_eq!(next.1 - ms(now), hours * 3_600_000, "{now}");
        }
        // 02:30 does not exist on that day.
        let skipped = typed_time("29.3.2026", "2:30", &berlin());
        assert_eq!(skipped, Some(ms("2026-03-29 03:30")));
    }

    #[test]
    fn half_typed_times_are_no_times() {
        for (day, time) in [("", "8"), ("24.12.", "8"), ("24.12.2026", ""), ("x", "y")] {
            assert_eq!(typed_time(day, time, &berlin()), None);
        }
        assert_eq!(
            typed_time("24.12.2026", "930", &berlin()),
            Some(ms("2026-12-24 09:30"))
        );
    }

    type Events = Rc<RefCell<Vec<TimeMenuEvent>>>;

    fn menu(cx: &mut TestAppContext) -> (Entity<TimeMenu>, Events, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut menu = TimeMenu::new(Theme::Ferripost, Mode::Light, Language::En, cx);
            menu.open(StringKey::TimeOther, None, "Plan".to_owned(), cx);
            window.focus(&menu.focus, cx);
            menu
        });
        let events = Events::default();
        let seen = events.clone();
        view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event, _| seen.borrow_mut().push(*event))
                .detach();
        });
        cx.simulate_resize(size(px(1000.), px(800.)));
        cx.run_until_parked();
        (view, events, cx)
    }

    #[gpui::test]
    fn a_number_a_click_and_enter_pick_a_suggestion(cx: &mut TestAppContext) {
        let (view, events, cx) = menu(cx);
        let options = view.read_with(cx, |menu, _| menu.options.clone());
        cx.simulate_keystrokes("2 down up down enter");
        let row = cx.debug_bounds("time-1").expect("first row");
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        let picked = [1, 1, 0].map(|i: usize| TimeMenuEvent::Pick(options[i].1));
        assert_eq!(*events.borrow(), picked);
    }

    #[gpui::test]
    fn numbers_in_the_fields_are_text(cx: &mut TestAppContext) {
        let (view, events, cx) = menu(cx);
        view.update_in(cx, |menu, window, cx| {
            menu.time.clear();
            window.focus(&menu.time_focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_input("1");
        assert!(events.borrow().is_empty());
        cx.simulate_input("730");
        cx.simulate_keystrokes("enter");
        let typed = view.read_with(cx, |menu, _| {
            assert_eq!(menu.time, "1730");
            menu.typed().expect("complete")
        });
        assert_eq!(*events.borrow(), [TimeMenuEvent::Pick(typed)]);
        assert_eq!(hhmm(typed), "17:30");
    }

    #[gpui::test]
    fn a_time_that_has_passed_cannot_be_picked(cx: &mut TestAppContext) {
        let (view, events, cx) = menu(cx);
        view.update(cx, |menu, cx| {
            menu.day = "2020-01-01".to_owned();
            // The menu stayed open until a suggestion was over.
            menu.options[0].1 = 1;
            cx.notify();
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("time-choose").expect("button");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.simulate_keystrokes("1");
        assert!(events.borrow().is_empty());
        view.read_with(cx, |menu, _| {
            assert!(menu.options.iter().all(|(_, at)| *at > now_ms()));
        });
    }
}
