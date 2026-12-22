//! The day and week view: the all-day row with bands on top, below it the
//! hours with overlap columns, the working hours tint and the line for now.

use chrono::{Datelike, NaiveDate, Timelike};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{
    Bounds, Context, CursorStyle, Div, FontWeight, MouseButton, MouseMoveEvent, Pixels, Stateful,
    Window, div, point, px, relative, rgb, rgba, size,
};

use crate::calendar_ui::blocks::{BlockRoom, NARROW_COL_PX, banner_bar, named_id, timed_block};
use crate::calendar_ui::format::weekday_short_upper;
use crate::calendar_ui::grid::{GridData, GridEvent, Slot};
use crate::calendar_ui::layout::{block_span, is_banner, layout_day_events, layout_spans};
use crate::calendar_ui::types::CalendarInstance;
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::measure;

/// Pixel height of one hour row.
pub const HOUR_H: f32 = 44.;
/// Width of the hour-label gutter.
pub const GUTTER: f32 = 60.;
/// Minutes a click/drag snaps to.
pub const SNAP_MIN: i64 = 15;
/// Working-hours tint.
pub const WORK_START: i64 = 8;
pub const WORK_END: i64 = 18;
/// Height of one all-day band row.
pub const BAR_H: f32 = 20.;
/// The first hour in view when the calendar opens.
const INITIAL_SCROLL_HOUR: f32 = 7.;

/// A pointer drag creating an event on the time grid (15-minute snapped).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Drag {
    /// The day column the drag started in (drags stay in their column).
    pub col: usize,
    /// Minute where the drag started, snapped to `SNAP_MIN`.
    pub anchor: i64,
    /// Minute under the pointer now, snapped to `SNAP_MIN`.
    pub current: i64,
}

impl Drag {
    /// The resulting slot `(start_min, end_min)`. A plain click makes a
    /// 60-minute event; a drag includes the step under the pointer.
    pub fn slot(&self) -> (i64, i64) {
        let start = self.anchor.min(self.current);
        let end = if self.anchor == self.current {
            (start + 60).min(1440)
        } else {
            (self.anchor.max(self.current) + SNAP_MIN).min(1440)
        };
        (start, end)
    }
}

/// Snaps a minute to the `SNAP_MIN` grid, within the day.
pub fn snap_minutes(raw: f32) -> i64 {
    if !raw.is_finite() {
        return 0;
    }
    let snapped = (raw / SNAP_MIN as f32).floor() * SNAP_MIN as f32;
    (snapped as i64).clamp(0, 1440 - SNAP_MIN)
}

fn y_of(minutes: i64) -> f32 {
    minutes as f32 * HOUR_H / 60.
}

/// The day/week hourly grid.
pub struct TimeGrid {
    pub(super) env: ReaderEnv,
    pub(super) data: GridData,
    scroll: gpui::ScrollHandle,
    /// Where the 24 hours of all days are in the window, scrolled or not.
    hours: Bounds<Pixels>,
    all_day: Bounds<Pixels>,
    drag: Option<Drag>,
}

impl gpui::EventEmitter<GridEvent> for TimeGrid {}

impl TimeGrid {
    pub fn new(env: ReaderEnv, data: GridData) -> Self {
        let scroll = gpui::ScrollHandle::new();
        scroll.set_offset(point(px(0.), px(8. - INITIAL_SCROLL_HOUR * HOUR_H)));
        Self {
            env,
            data,
            scroll,
            hours: Bounds::default(),
            all_day: Bounds::default(),
            drag: None,
        }
    }

    pub fn drag(&self) -> Option<Drag> {
        self.drag
    }

    fn col_width(&self) -> f32 {
        f32::from(self.hours.size.width) / self.data.days.len().max(1) as f32
    }

    fn minute_at(&self, window_y: Pixels) -> i64 {
        snap_minutes(f32::from(window_y - self.hours.top()) / HOUR_H * 60.)
    }

    fn begin_drag(&mut self, col: usize, window_y: Pixels, cx: &mut Context<Self>) {
        if self.data.can_create {
            let minute = self.minute_at(window_y);
            self.drag = Some(Drag {
                col,
                anchor: minute,
                current: minute,
            });
            cx.notify();
        }
    }

    fn move_drag(&mut self, window_y: Pixels, cx: &mut Context<Self>) {
        let minute = self.minute_at(window_y);
        if let Some(drag) = self.drag.as_mut().filter(|drag| drag.current != minute) {
            drag.current = minute;
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        cx.notify();
        let Some(&day) = self.data.days.get(drag.col) else {
            return;
        };
        let (start_min, end_min) = drag.slot();
        let width = px(self.col_width());
        let origin = self.hours.origin + point(width * drag.col as f32, px(y_of(start_min)));
        cx.emit(GridEvent::Create(Slot {
            day,
            start_min,
            end_min,
            all_day: false,
            bounds: Bounds::new(origin, size(width, px(y_of(end_min - start_min)))),
        }));
    }

    /// One cell per day, with the line on its left.
    fn day_cell(&self) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .border_l_1()
            .border_color(rgb(self.env.palette().border))
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let today = env.now.date_naive();
        let days = self.data.days.iter().enumerate().map(|(i, &day)| {
            let is_today = day == today;
            self.day_cell()
                .id(named_id("cal-head-day", i))
                .debug_selector(|| format!("cal-head-day-{i}"))
                .flex()
                .items_baseline()
                .justify_center()
                .gap(px(6.))
                .pt(px(7.))
                .pb(px(6.))
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(GridEvent::ShowDay(day))))
                .child(
                    div()
                        .fs_xs()
                        .line_tight()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if is_today { p.accent } else { p.text2 }))
                        .child(weekday_short_upper(env.lang, day)),
                )
                .child(
                    div()
                        .px(px(5.))
                        .fs_lg()
                        .line_tight()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if is_today { p.on_accent } else { p.text }))
                        .when(is_today, |el| el.bg(rgb(p.accent)))
                        .child(day.day().to_string()),
                )
        });
        div()
            .debug_selector(|| "cal-head".into())
            .flex()
            .flex_none()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(div().flex_none().w(px(GUTTER)))
            .children(days.collect::<Vec<_>>())
    }

    fn all_day_row(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let today = env.now.date_naive();
        let days = &self.data.days;
        let banners: Vec<CalendarInstance> = self
            .data
            .events
            .iter()
            .filter(|e| is_banner(e))
            .cloned()
            .collect();
        let (spans, lanes) = layout_spans(&banners, days, &chrono::Local);
        let columns = days.len().max(1) as f32;
        let width = px(f32::from(self.all_day.size.width) / columns);

        let cells = days.iter().enumerate().map(|(i, &day)| {
            let origin = self.all_day.origin + point(width * i as f32, px(0.));
            let bounds = Bounds::new(origin, size(width, self.all_day.size.height));
            self.day_cell()
                .id(named_id("cal-allday-cell", i))
                .debug_selector(|| format!("cal-allday-cell-{i}"))
                .h_full()
                .when(day == today, |el| el.bg(rgba((p.selected << 8) | 0x73)))
                .when(self.data.can_create, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(GridEvent::Create(Slot::all_day(day, bounds)));
                        }))
                })
        });
        let bars = spans.iter().enumerate().map(|(i, span)| {
            let event = &span.item;
            let item = event.clone();
            div()
                .id(named_id("cal-banner", i))
                .debug_selector(|| format!("cal-banner-{i}"))
                .absolute()
                .left(relative(span.start_col as f32 / columns))
                .w(relative((span.end_col - span.start_col) as f32 / columns))
                .top(px(3. + span.lane as f32 * BAR_H))
                .h(px(18.))
                .when(!span.clipped_start, |el| el.pl(px(2.)))
                .when(!span.clipped_end, |el| el.pr(px(2.)))
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(GridEvent::Open(Box::new(item.clone())));
                }))
                .child(banner_bar(
                    env,
                    event,
                    self.data.color_of(event),
                    self.data.is_selected(event),
                ))
        });
        let (cells, bars): (Vec<_>, Vec<_>) = (cells.collect(), bars.collect());

        div()
            .debug_selector(|| "cal-allday".into())
            .flex()
            .flex_none()
            .min_h(px(26.))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex_none()
                    .w(px(GUTTER))
                    .pt(px(7.))
                    .pr(px(4.))
                    .fs_xs()
                    .line_tight()
                    .whitespace_nowrap()
                    .text_right()
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::CvAllDayShort)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .flex()
                    .h(px(4. + BAR_H * lanes.max(1) as f32))
                    .children(cells)
                    .children(bars)
                    .child(measure(cx, |grid, bounds| {
                        let changed = grid.all_day != bounds;
                        grid.all_day = bounds;
                        changed
                    })),
            )
    }

    fn block(
        &self,
        id: usize,
        placed: &crate::calendar_ui::layout::Placed,
        day: NaiveDate,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let col_width = self.col_width();
        let span = block_span(placed.col, placed.cols, col_width);
        let room = BlockRoom {
            compact: placed.bottom - placed.top < 40,
            width: col_width * span.width / 100. - 3.,
            narrow: col_width > 0. && col_width < NARROW_COL_PX,
        };
        let event = &placed.item;
        let item = event.clone();
        div()
            .id(named_id("cal-event", id))
            .debug_selector(|| format!("cal-event-{id}"))
            .absolute()
            .top(px(y_of(placed.top)))
            .h(px((y_of(placed.bottom - placed.top) - 1.).max(14.)))
            .left(relative(span.left / 100.))
            .w(relative(span.width / 100.))
            .pl(px(1.))
            .pr(px(2.))
            .cursor_pointer()
            // A block covers those below it, for the pointer too. Pressing it
            // does not start a new event in the column.
            .block_mouse_except_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(GridEvent::Open(Box::new(item.clone())));
            }))
            .child(timed_block(
                &self.env,
                event,
                self.data.color_of(event),
                self.data.is_selected(event),
                room,
                day,
            ))
    }

    fn day_column(
        &self,
        timed: &[CalendarInstance],
        day: NaiveDate,
        col: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let env = &self.env;
        let p = env.palette();
        let is_today = day == env.now.date_naive();
        // The order of the columns is also the order of the cascade.
        let blocks: Vec<_> = layout_day_events(timed, day, &chrono::Local)
            .iter()
            .enumerate()
            .map(|(i, placed)| self.block(col * 100 + i, placed, day, cx))
            .collect();
        let ghost = self.drag.filter(|drag| drag.col == col).map(|drag| {
            let (start, end) = drag.slot();
            div()
                .debug_selector(|| format!("cal-ghost-{col}"))
                .absolute()
                .top(px(y_of(start)))
                .h(px(y_of(end - start)))
                .left(px(2.))
                .right(px(2.))
                .border_1()
                .border_dashed()
                .border_color(rgb(p.border_strong))
                .bg(rgba((p.accent << 8) | 0x1a))
        });
        let now = is_today.then(|| {
            let minutes = i64::from(env.now.hour() * 60 + env.now.minute());
            div()
                .debug_selector(|| format!("cal-now-{col}"))
                .absolute()
                .top(px(y_of(minutes)))
                .left_0()
                .w_full()
                .h(px(1.5))
                .bg(rgb(p.accent))
                .child(
                    div()
                        .absolute()
                        .left(px(-3.))
                        .top(px(-2.5))
                        .size(px(6.))
                        .bg(rgb(p.accent)),
                )
        });

        self.day_cell()
            .debug_selector(|| format!("cal-col-{col}"))
            .relative()
            .h_full()
            .when(is_today, |el| el.bg(rgba((p.selected << 8) | 0x73)))
            .when(self.data.can_create, |el| el.cursor(CursorStyle::Crosshair))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |grid, event: &gpui::MouseDownEvent, _, cx| {
                    grid.begin_drag(col, event.position.y, cx);
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(y_of(WORK_START * 60)))
                    .h(px(y_of((WORK_END - WORK_START) * 60)))
                    .left_0()
                    .w_full()
                    .bg(rgba((p.selected << 8) | 0x61)),
            )
            .children((0..24).map(|hour| {
                div()
                    .absolute()
                    .top(px(hour as f32 * HOUR_H))
                    .left_0()
                    .w_full()
                    .h(px(1.))
                    .bg(rgb(p.border))
            }))
            .children(blocks)
            .children(ghost)
            .children(now)
    }

    fn gutter(&self) -> Div {
        let p = self.env.palette();
        div()
            .debug_selector(|| "cal-gutter".into())
            .flex_none()
            .w(px(GUTTER))
            .relative()
            .children((1..24).map(|hour| {
                div()
                    .absolute()
                    .top(px(hour as f32 * HOUR_H - 6.))
                    .right(px(6.))
                    .fs_xs()
                    .line_height(px(12.))
                    .text_color(rgb(p.text3))
                    .child(format!("{hour:02}:00"))
            }))
    }
}

impl gpui::Render for TimeGrid {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let timed: Vec<CalendarInstance> = self
            .data
            .events
            .iter()
            .filter(|e| !is_banner(e))
            .cloned()
            .collect();
        let columns: Vec<Div> = (self.data.days.clone().into_iter().enumerate())
            .map(|(col, day)| self.day_column(&timed, day, col, cx))
            .collect();
        let end_drag =
            |grid: &mut Self, _: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<Self>| {
                grid.end_drag(cx);
            };

        div()
            .debug_selector(|| "time-grid".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.header(cx))
            .child(self.all_day_row(cx))
            .child(
                div()
                    .id("cal-body")
                    .debug_selector(|| "cal-body".into())
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    // The drag goes on when the pointer leaves its column.
                    .on_mouse_move(cx.listener(|grid, event: &MouseMoveEvent, _, cx| {
                        grid.move_drag(event.position.y, cx);
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(end_drag))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(end_drag))
                    .child(
                        div().flex().h(px(24. * HOUR_H)).child(self.gutter()).child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .relative()
                                .children(columns)
                                .child(measure(cx, |grid, bounds| {
                                    let changed = grid.hours.size != bounds.size;
                                    grid.hours = bounds;
                                    changed
                                })),
                        ),
                    ),
            )
    }
}
