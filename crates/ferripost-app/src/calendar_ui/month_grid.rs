//! The month grid: 6-row × 7-column
//! month grid (Mon–Sun weeks) with per-day event pills and a "+N more"
//! overflow indicator that opens the day view.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use chrono::{Datelike, NaiveDate};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::blocks::month_chip;
use crate::calendar_ui::format::weekday_short_upper;
use crate::calendar_ui::layout::{events_by_day, is_banner};
use crate::calendar_ui::types::CalendarInstance;
use crate::reader::ReaderEnv;

/// Fallback visible entries per cell before the first measure.
pub const FALLBACK_ROWS: usize = 3;

/// A month-grid callback passing an event.
pub type MonthEventHandler = Rc<dyn Fn(&CalendarInstance, &mut Window, &mut App)>;
/// A month-grid callback passing a day (day-number or "+N more" click).
pub type MonthDayHandler = Rc<dyn Fn(NaiveDate, &mut Window, &mut App)>;
/// A month-grid callback passing a quick-create slot (all-day on that day).
pub type MonthSlotHandler = Rc<dyn Fn(NaiveDate, &mut Window, &mut App)>;

/// The 6×7 month grid.
pub struct MonthGrid {
    env: ReaderEnv,
    weeks: Vec<Vec<NaiveDate>>,
    anchor: NaiveDate,
    events: Vec<CalendarInstance>,
    colors: std::collections::HashMap<i64, u32>,
    sel_key: Option<String>,
    can_create: bool,
    /// Visible event rows per cell (measured by the composition root).
    per_cell: usize,
    on_select: Option<MonthEventHandler>,
    on_open: Option<MonthEventHandler>,
    on_create: Option<MonthSlotHandler>,
    on_day_click: Option<MonthDayHandler>,
}

impl MonthGrid {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        env: ReaderEnv,
        weeks: Vec<Vec<NaiveDate>>,
        anchor: NaiveDate,
        events: Vec<CalendarInstance>,
        colors: std::collections::HashMap<i64, u32>,
        sel_key: Option<String>,
        can_create: bool,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            weeks,
            anchor,
            events,
            colors,
            sel_key,
            can_create,
            per_cell: FALLBACK_ROWS,
            on_select: None,
            on_open: None,
            on_create: None,
            on_day_click: None,
        }
    }

    pub fn on_select(
        mut self,
        f: impl Fn(&CalendarInstance, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(f));
        self
    }

    pub fn on_open(
        mut self,
        f: impl Fn(&CalendarInstance, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open = Some(Rc::new(f));
        self
    }

    pub fn on_create(mut self, f: impl Fn(NaiveDate, &mut Window, &mut App) + 'static) -> Self {
        self.on_create = Some(Rc::new(f));
        self
    }

    pub fn on_day_click(mut self, f: impl Fn(NaiveDate, &mut Window, &mut App) + 'static) -> Self {
        self.on_day_click = Some(Rc::new(f));
        self
    }

    /// Set the measured visible rows per cell.
    pub fn set_per_cell(&mut self, rows: usize, cx: &mut Context<Self>) {
        self.per_cell = rows.max(1);
        cx.notify();
    }

    /// Set the visible rows per cell at construction (measured by the sheet).
    pub(super) fn with_per_cell(mut self, rows: usize) -> Self {
        self.per_cell = rows.max(1);
        self
    }

    fn color_of(&self, calendar_id: i64) -> u32 {
        self.colors
            .get(&calendar_id)
            .copied()
            .unwrap_or(crate::calendar_ui::palette::CALENDAR_PALETTE[0])
    }

    fn cell(&self, day: NaiveDate, index: usize, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let today = env.now.date_naive();
        let is_today = day == today;
        let outside = day.month() != self.anchor.month();
        let all_days: Vec<NaiveDate> = self.weeks.iter().flatten().copied().collect();
        let by_day = events_by_day(&self.events, &all_days, &chrono::Local);
        let list = by_day.get(&day).cloned().unwrap_or_default();
        // "+k more" takes up a row itself → show one row less.
        let overflow = list.len() > self.per_cell;
        let shown = if overflow {
            &list[..self.per_cell.saturating_sub(1)]
        } else {
            &list[..]
        };
        let hidden = list.len() - shown.len();

        let on_create = self.on_create.clone();
        let on_day_click = self.on_day_click.clone();
        let on_open = self.on_open.clone();
        let can_create = self.can_create;
        let sel_key = self.sel_key.clone();

        let mut chips: Vec<Div> = Vec::new();
        for (i, ev) in shown.iter().enumerate() {
            let color = self.color_of(ev.calendar_id);
            let selected = sel_key.as_deref() == Some(ev.key.as_str());
            let banner = is_banner(ev);
            let on_open = on_open.clone();
            let item = ev.clone();
            chips.push(
                div().w_full().child(
                    div()
                        .id(crate::calendar_ui::blocks::named_id(
                            "cal-chip",
                            index * 10 + i,
                        ))
                        .debug_selector(|| format!("cal-chip-{index}-{i}"))
                        .w_full()
                        .cursor_pointer()
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_open {
                                cb(&item, window, cx);
                            }
                        }))
                        .child(month_chip(env, ev, color, selected, banner, day, p)),
                ),
            );
        }

        let more_label = (hidden > 0).then(|| {
            let on_day_click = on_day_click.clone();
            div()
                .id(crate::calendar_ui::blocks::named_id("cal-more", index))
                .debug_selector(|| format!("cal-more-{index}"))
                .cursor_pointer()
                .fs_xs()
                .text_color(rgb(p.accent))
                .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                    if let Some(cb) = &on_day_click {
                        cb(day, window, cx);
                    }
                }))
                .child(env.fmt(StringKey::CvMore, &[("n", &hidden.to_string())]))
        });

        div()
            .debug_selector(|| format!("cal-cell-{index}"))
            .flex_1()
            .flex()
            .flex_col()
            .gap_0p5()
            .min_h(px(0.))
            .overflow_hidden()
            .border_l_1()
            .border_t_1()
            .border_color(rgb(p.border))
            .when(outside, |el| el.bg(rgb(p.app)).opacity(0.6))
            .when(is_today, |el| el.bg(rgb(p.accent_subtle)))
            .child(
                div().flex().items_center().px_1().py_0p5().child(
                    div()
                        .id(crate::calendar_ui::blocks::named_id("cal-cell-num", index))
                        .debug_selector(|| format!("cal-cell-num-{index}"))
                        .cursor_pointer()
                        .fs_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if is_today {
                            p.on_accent
                        } else if outside {
                            p.text3
                        } else {
                            p.text
                        }))
                        .when(is_today, |el| {
                            el.rounded_full().bg(rgb(p.accent)).px_1p5().py_0p5()
                        })
                        .on_click({
                            let on_day_click = on_day_click.clone();
                            cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_day_click {
                                    cb(day, window, cx);
                                }
                            })
                        })
                        .child(day.day().to_string()),
                ),
            )
            .children(chips)
            .when_some(more_label, |el, more| el.child(more))
            .when(can_create, |el| {
                let on_create = on_create.clone();
                el.child(
                    div()
                        .id(crate::calendar_ui::blocks::named_id(
                            "cal-cell-create",
                            index,
                        ))
                        .debug_selector(|| format!("cal-cell-create-{index}"))
                        .cursor_pointer()
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .px_1()
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_create {
                                cb(day, window, cx);
                            }
                        }))
                        .child("+"),
                )
            })
    }
}

impl gpui::Render for MonthGrid {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let weeks = self.weeks.clone();

        // Weekday header from the first week.
        let header: Vec<Div> = weeks
            .first()
            .map(|w| {
                w.iter()
                    .map(|&d| {
                        div()
                            .flex_1()
                            .text_center()
                            .fs_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .py_1()
                            .child(weekday_short_upper(env.lang, d))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut rows: Vec<Div> = Vec::new();
        for (wi, week) in weeks.iter().enumerate() {
            let mut cells: Vec<Div> = Vec::new();
            for (di, &d) in week.iter().enumerate() {
                cells.push(self.cell(d, wi * 7 + di, cx));
            }
            rows.push(div().flex().flex_1().min_h(px(0.)).children(cells));
        }

        div()
            .id("month-grid")
            .debug_selector(|| "month-grid".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .debug_selector(|| "cal-month-head".into())
                    .flex()
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .children(header),
            )
            .child(
                div()
                    .debug_selector(|| "cal-month-body".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .children(rows),
            )
            .text_color(rgb(p.text))
    }
}
