//! The month view: weeks from Monday to Sunday with the events of each day.
//! What does not fit is behind "+n more", which opens the day.

use chrono::{Datelike, NaiveDate};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{
    Bounds, Context, Div, FontWeight, Pixels, Stateful, Window, div, point, px, relative, rgb,
    rgba, size,
};

use crate::calendar_ui::blocks::{month_chip, named_id};
use crate::calendar_ui::format::weekday_short_upper;
use crate::calendar_ui::grid::{GridData, GridEvent, Slot};
use crate::calendar_ui::layout::{events_by_day, is_banner};
use crate::calendar_ui::types::CalendarInstance;
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::measure;

/// Entries per cell before the first measure.
const FALLBACK_ROWS: usize = 3;
/// Height of an entry with its gap.
const CHIP_H: f32 = 19.;
/// Height of the day number with its gap.
const DAY_HEAD_H: f32 = 24.;
/// Narrower cells leave out the times.
const NARROW_CELL_PX: f32 = 100.;

pub struct MonthGrid {
    pub(super) env: ReaderEnv,
    pub(super) data: GridData,
    /// A day of the month that is shown; days of other months are pale.
    pub(super) anchor: NaiveDate,
    body: Bounds<Pixels>,
}

impl gpui::EventEmitter<GridEvent> for MonthGrid {}

impl MonthGrid {
    pub fn new(env: ReaderEnv, data: GridData, anchor: NaiveDate) -> Self {
        Self {
            env,
            data,
            anchor,
            body: Bounds::default(),
        }
    }

    fn weeks(&self) -> usize {
        (self.data.days.len() / 7).max(1)
    }

    fn cell_size(&self) -> gpui::Size<Pixels> {
        let body = self.body.size;
        size(body.width / 7., body.height / self.weeks() as f32)
    }

    /// How many entries fit into a cell.
    pub fn rows_per_cell(&self) -> usize {
        let height = f32::from(self.cell_size().height);
        if height <= 0. {
            return FALLBACK_ROWS;
        }
        (((height - DAY_HEAD_H - 4.) / CHIP_H).floor() as usize).max(1)
    }

    fn cell(
        &self,
        day: NaiveDate,
        index: usize,
        list: &[CalendarInstance],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let env = &self.env;
        let p = env.palette();
        let is_today = day == env.now.date_naive();
        let outside = day.month() != self.anchor.month();
        let cell = self.cell_size();
        let narrow = cell.width > px(0.) && cell.width < px(NARROW_CELL_PX);
        let (column, row) = ((index % 7) as f32, (index / 7) as f32);
        let origin = self.body.origin + point(cell.width * column, cell.height * row);
        let bounds = Bounds::new(origin, cell);
        // "+n more" takes up a row itself.
        let rows = self.rows_per_cell();
        let shown = if list.len() > rows {
            rows - 1
        } else {
            list.len()
        };
        let hidden = list.len() - shown;
        let show_day =
            move |_: &mut Self, _: &gpui::ClickEvent, _: &mut Window, cx: &mut Context<_>| {
                cx.stop_propagation();
                cx.emit(GridEvent::ShowDay(day));
            };

        let chips = list[..shown].iter().enumerate().map(|(i, event)| {
            let item = event.clone();
            div()
                .id(named_id("cal-chip", index * 100 + i))
                .debug_selector(|| format!("cal-chip-{index}-{i}"))
                .flex_none()
                .w_full()
                .h(px(18.))
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(GridEvent::Open(Box::new(item.clone())));
                }))
                .child(month_chip(
                    env,
                    event,
                    self.data.color_of(event),
                    self.data.is_selected(event),
                    is_banner(event),
                    narrow,
                    day,
                ))
        });
        let chips: Vec<_> = chips.collect();

        div()
            .id(named_id("cal-cell", index))
            .debug_selector(|| format!("cal-cell-{index}"))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(1.))
            .px(px(4.))
            .py(px(3.))
            .overflow_hidden()
            .border_t_1()
            .when(!index.is_multiple_of(7), |el| el.border_l_1())
            .border_color(rgb(p.border))
            .when(outside, |el| el.bg(rgba((p.pane << 8) | 0xb3)))
            .when(is_today, |el| el.bg(rgba((p.selected << 8) | 0x73)))
            .when(self.data.can_create, |el| {
                el.cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(GridEvent::Create(Slot::all_day(day, bounds)));
                    }))
            })
            .child(
                div().flex().flex_none().child(
                    div()
                        .id(named_id("cal-cell-num", index))
                        .debug_selector(|| format!("cal-cell-num-{index}"))
                        .flex_none()
                        .h(px(18.))
                        .px(px(5.))
                        .fs_xs()
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if outside { p.text3 } else { p.text }))
                        .when(!is_today, |el| el.hover(|el| el.bg(rgb(p.selected))))
                        .when(is_today, |el| {
                            el.bg(rgb(p.accent))
                                .text_color(rgb(p.on_accent))
                                .hover(|el| el.bg(rgb(p.accent_hover)))
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(show_day))
                        .child(day.day().to_string()),
                ),
            )
            .children(chips)
            .when(hidden > 0, |el| {
                el.child(
                    div()
                        .id(named_id("cal-more", index))
                        .debug_selector(|| format!("cal-more-{index}"))
                        .flex_none()
                        .h(px(16.))
                        .px(px(5.))
                        .fs_xs()
                        .line_height(px(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.text2))
                        .hover(|el| el.bg(rgb(p.selected)))
                        .cursor_pointer()
                        .on_click(cx.listener(show_day))
                        .child(env.fmt(StringKey::CvMore, &[("n", &hidden.to_string())])),
                )
            })
    }
}

impl gpui::Render for MonthGrid {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let days = self.data.days.clone();
        let by_day = events_by_day(&self.data.events, &days, &chrono::Local);
        let head = days.iter().take(7).enumerate().map(|(i, &day)| {
            div()
                .flex_1()
                .min_w_0()
                .px(px(8.))
                .py(px(6.))
                .when(i > 0, |el| el.border_l_1())
                .border_color(rgb(p.border))
                .fs_xs()
                .line_tight()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .child(weekday_short_upper(self.env.lang, day))
        });
        let head: Vec<_> = head.collect();
        let mut rows = Vec::new();
        for (week, days) in days.chunks(7).enumerate() {
            let mut cells = Vec::new();
            for (i, &day) in days.iter().enumerate() {
                let list = by_day.get(&day).map_or(&[][..], Vec::as_slice);
                cells.push(self.cell(day, week * 7 + i, list, cx));
            }
            let height = relative(1. / self.weeks() as f32);
            rows.push(div().flex().w_full().h(height).children(cells));
        }

        div()
            .debug_selector(|| "month-grid".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .debug_selector(|| "cal-month-head".into())
                    .flex()
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .children(head),
            )
            .child(
                div()
                    .debug_selector(|| "cal-month-body".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .children(rows)
                    .child(measure(cx, |grid, bounds| {
                        let changed = grid.body != bounds;
                        grid.body = bounds;
                        changed
                    })),
            )
    }
}
