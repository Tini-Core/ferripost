//! The day/week time grid: all-day row
//! on top (bands), below it the hourly grid with overlap columns, working-hours
//! shading (08–18) and the live current-time indicator line.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use chrono::{Datelike, NaiveDate, Timelike};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, relative, rgb};

use crate::calendar_ui::blocks::{banner_bar, timed_block};
use crate::calendar_ui::format::weekday_short_upper;
use crate::calendar_ui::layout::{block_span, is_banner, layout_day_events, layout_spans};
use crate::calendar_ui::types::CalendarInstance;
use crate::reader::ReaderEnv;

/// Pixel height of one hour row.
pub const HOUR_H: f32 = 44.;
/// Width of the hour-label gutter.
pub const GUTTER: f32 = 60.;
/// Minutes a click/drag snaps to.
pub const SNAP_MIN: i64 = 15;
/// Working-hours shading.
pub const WORK_START: i64 = 8;
pub const WORK_END: i64 = 18;
/// Height of one all-day band row.
pub const BAR_H: f32 = 20.;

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
    /// The resulting slot `(start_min, end_min)`. A plain click (no move)
    /// makes a 60-minute event; a drag spans anchor..=current plus one snap
    /// step, clamped to the day (`finishDrag`).
    pub fn slot(&self) -> (i64, i64) {
        let start = self.anchor.min(self.current);
        let end = if self.anchor == self.current {
            (start + 60).min(1440)
        } else {
            (self.anchor.max(self.current) + SNAP_MIN).min(1440)
        };
        (start, end)
    }

    /// The ghost preview geometry `(top_min, height_min)`.
    pub fn ghost(&self) -> (i64, i64) {
        let (start, end) = self.slot();
        (start, end - start)
    }
}

/// Snap a raw minute value to the `SNAP_MIN` grid, clamped to the day
/// (`snapMinutes`).
pub fn snap_minutes(raw: f32) -> i64 {
    if !raw.is_finite() {
        return 0;
    }
    let snapped = (raw / SNAP_MIN as f32).floor() * SNAP_MIN as f32;
    (snapped as i64).clamp(0, 1440 - SNAP_MIN)
}

/// A grid callback passing an event.
pub type EventHandler = Rc<dyn Fn(&CalendarInstance, &mut Window, &mut App)>;
/// A grid callback passing a quick-create slot (day + start/end minutes).
pub type SlotHandler = Rc<dyn Fn(NaiveDate, i64, i64, bool, &mut Window, &mut App)>;
/// A grid callback passing a day (header click → day view).
pub type GridDayHandler = Rc<dyn Fn(NaiveDate, &mut Window, &mut App)>;

/// The day/week hourly grid.
pub struct TimeGrid {
    scroll: gpui::ScrollHandle,
    env: ReaderEnv,
    days: Vec<NaiveDate>,
    events: Vec<CalendarInstance>,
    colors: std::collections::HashMap<i64, u32>,
    sel_key: Option<String>,
    can_create: bool,
    /// Width of one day column in px (drives cascade vs side-by-side).
    col_width: f32,
    /// Window-y of the day-column 0:00 line at scroll offset zero (measured
    /// by the composition root; drives drag minute computation).
    grid_origin_y: f32,
    /// The active pointer drag (15-min snapped create), if any.
    drag: Option<Drag>,
    on_select: Option<EventHandler>,
    on_open: Option<EventHandler>,
    on_create: Option<SlotHandler>,
    on_day_click: Option<GridDayHandler>,
}

impl TimeGrid {
    pub fn new(
        env: ReaderEnv,
        days: Vec<NaiveDate>,
        events: Vec<CalendarInstance>,
        colors: std::collections::HashMap<i64, u32>,
        sel_key: Option<String>,
        can_create: bool,
        _cx: &mut Context<Self>,
    ) -> Self {
        let scroll = gpui::ScrollHandle::new();
        Self {
            scroll,
            env,
            days,
            events,
            colors,
            sel_key,
            can_create,
            col_width: 120.,
            grid_origin_y: 0.,
            drag: None,
            on_select: None,
            on_open: None,
            on_create: None,
            on_day_click: None,
        }
    }

    pub(super) fn with_scroll(mut self, scroll: gpui::ScrollHandle) -> Self {
        self.scroll = scroll;
        self
    }

    /// Set the day-column width at construction (measured by the sheet).
    pub(super) fn with_col_width(mut self, width: f32) -> Self {
        if width > 0. {
            self.col_width = width;
        }
        self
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

    pub fn on_create(
        mut self,
        f: impl Fn(NaiveDate, i64, i64, bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_create = Some(Rc::new(f));
        self
    }

    pub fn on_day_click(mut self, f: impl Fn(NaiveDate, &mut Window, &mut App) + 'static) -> Self {
        self.on_day_click = Some(Rc::new(f));
        self
    }

    /// Set the measured day-column width.
    pub fn set_col_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.col_width = width;
        cx.notify();
    }

    /// Set the measured window-y of the day-column 0:00 line (scroll offset
    /// zero). Used to turn pointer positions into minutes while dragging.
    pub fn set_grid_origin(&mut self, y: f32, cx: &mut Context<Self>) {
        self.grid_origin_y = y;
        cx.notify();
    }

    /// The snapped minute under a window-y pointer position.
    pub fn minute_at(&self, window_y: f32) -> i64 {
        let scroll_y: f32 = self.scroll.offset().y.into();
        let content_y = window_y - self.grid_origin_y + scroll_y;
        snap_minutes(content_y / HOUR_H * 60.)
    }

    /// Begin a create-drag in `col` at the pointer's window-y.
    pub fn begin_drag(&mut self, col: usize, window_y: f32, cx: &mut Context<Self>) {
        if !self.can_create {
            return;
        }
        let minute = self.minute_at(window_y);
        self.drag = Some(Drag {
            col,
            anchor: minute,
            current: minute,
        });
        cx.notify();
    }

    /// Move the active drag (only within its starting column).
    pub fn move_drag(&mut self, col: usize, window_y: f32, cx: &mut Context<Self>) {
        let minute = self.minute_at(window_y);
        let Some(drag) = &mut self.drag else {
            return;
        };
        if drag.col != col {
            return;
        }
        if minute != drag.current {
            drag.current = minute;
            cx.notify();
        }
    }

    /// End the active drag; returns the created slot `(col, start, end)`.
    pub fn end_drag(&mut self, cx: &mut Context<Self>) -> Option<(usize, i64, i64)> {
        let drag = self.drag.take()?;
        let (start, end) = drag.slot();
        cx.notify();
        Some((drag.col, start, end))
    }

    /// The active drag, for rendering the ghost preview.
    pub fn drag(&self) -> Option<Drag> {
        self.drag
    }

    fn color_of(&self, calendar_id: i64) -> u32 {
        self.colors
            .get(&calendar_id)
            .copied()
            .unwrap_or(crate::calendar_ui::palette::CALENDAR_PALETTE[0])
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let today = env.now.date_naive();
        let on_day_click = self.on_day_click.clone();
        let mut cells: Vec<Div> = vec![
            div()
                .flex_none()
                .w(px(GUTTER))
                .debug_selector(|| "cal-head-gutter".into()),
        ];
        for (i, &d) in self.days.iter().enumerate() {
            let is_today = d == today;
            let on_day_click = on_day_click.clone();
            cells.push(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_0p5()
                    .py_1()
                    .border_l_1()
                    .border_color(rgb(p.border))
                    .child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id("cal-head-day", i))
                            .debug_selector(|| format!("cal-head-day-{i}"))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_0p5()
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_day_click {
                                    cb(d, window, cx);
                                }
                            }))
                            .child(
                                div()
                                    .fs_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if is_today { p.accent } else { p.text3 }))
                                    .child(weekday_short_upper(env.lang, d)),
                            )
                            .child(
                                div()
                                    .fs_md()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(if is_today { p.on_accent } else { p.text }))
                                    .when(is_today, |el| {
                                        el.rounded_full().bg(rgb(p.accent)).px_1p5()
                                    })
                                    .child(d.day().to_string()),
                            ),
                    ),
            );
        }
        div()
            .debug_selector(|| "cal-head".into())
            .flex()
            .flex_none()
            .border_b_1()
            .border_color(rgb(p.border))
            .children(cells)
    }

    fn all_day_row(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let today = env.now.date_naive();
        let banners: Vec<CalendarInstance> = self
            .events
            .iter()
            .filter(|e| is_banner(e))
            .cloned()
            .collect();
        let (spans, lanes) = layout_spans(&banners, &self.days, &chrono::Local);
        let lane_rows = lanes.max(1);
        let n_days = self.days.len().max(1) as f32;
        let on_create = self.on_create.clone();
        let on_open = self.on_open.clone();
        let can_create = self.can_create;
        let sel_key = self.sel_key.clone();

        // Day-column backgrounds + click targets, inside a relative container
        // so the banner bars can be positioned across columns by lane.
        let mut day_cells: Vec<Div> = Vec::new();
        for (i, &d) in self.days.iter().enumerate() {
            let is_today = d == today;
            let on_create = on_create.clone();
            day_cells.push(
                div()
                    .flex_1()
                    .h_full()
                    .border_l_1()
                    .border_color(rgb(p.border))
                    .when(is_today, |el| el.bg(rgb(p.accent_subtle)))
                    .child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id("cal-allday-cell", i))
                            .debug_selector(|| format!("cal-allday-cell-{i}"))
                            .w_full()
                            .h_full()
                            .when(can_create, |el| {
                                el.cursor_pointer().on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_create {
                                            cb(d, 0, 1440, true, window, cx);
                                        }
                                    },
                                ))
                            }),
                    ),
            );
        }

        // Banner bars positioned across their column span and lane, with
        // clipping indicators when the event starts/ends outside the view.
        let mut bars: Vec<Div> = Vec::new();
        for (i, span) in spans.iter().enumerate() {
            let color = self.color_of(span.item.calendar_id);
            let selected = sel_key.as_deref() == Some(span.item.key.as_str());
            let on_open = on_open.clone();
            let item = span.item.clone();
            let left = span.start_col as f32 / n_days;
            let width = (span.end_col - span.start_col) as f32 / n_days;
            let top = span.lane as f32 * BAR_H;
            bars.push(
                div()
                    .absolute()
                    .left(relative(left))
                    .w(relative(width))
                    .top(px(top))
                    .h(px(BAR_H))
                    .px(px(1.))
                    .child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id("cal-banner", i))
                            .debug_selector(|| format!("cal-banner-{i}"))
                            .w_full()
                            .h_full()
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_open {
                                    cb(&item, window, cx);
                                }
                            }))
                            .child(banner_bar(
                                env,
                                &span.item,
                                color,
                                selected,
                                span.clipped_start,
                                span.clipped_end,
                                p,
                            )),
                    ),
            );
        }

        div()
            .debug_selector(|| "cal-allday".into())
            .flex()
            .flex_none()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .flex_none()
                    .w(px(GUTTER))
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .px_1()
                    .py_1()
                    .child(env.t(StringKey::CvAllDayShort)),
            )
            .child(
                div()
                    .flex_1()
                    .relative()
                    .h(px(BAR_H * lane_rows as f32))
                    .min_w(px(0.))
                    .child(div().flex().h_full().children(day_cells))
                    .children(bars),
            )
    }

    fn day_column(&self, day: NaiveDate, col: usize, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let today = env.now.date_naive();
        let is_today = day == today;
        let timed: Vec<CalendarInstance> = self
            .events
            .iter()
            .filter(|e| !is_banner(e))
            .cloned()
            .collect();
        let placed = layout_day_events(&timed, day, &chrono::Local);
        let on_open = self.on_open.clone();
        let can_create = self.can_create;
        let sel_key = self.sel_key.clone();
        let col_width = self.col_width;
        let on_create = self.on_create.clone();

        let mut blocks: Vec<Div> = Vec::new();
        for (i, pl) in placed.iter().enumerate() {
            let span = block_span(pl.col, pl.cols, col_width);
            let color = self.color_of(pl.item.calendar_id);
            let selected = sel_key.as_deref() == Some(pl.item.key.as_str());
            let compact = pl.bottom - pl.top < 40;
            let width_px = col_width * span.width / 100. - 3.;
            let tiny = width_px < crate::calendar_ui::blocks::TINY_BLOCK_PX;
            let on_open = on_open.clone();
            let item = pl.item.clone();
            blocks.push(
                div()
                    .absolute()
                    .top(px(pl.top as f32 * HOUR_H / 60.))
                    .h(px(((pl.bottom - pl.top) as f32 * HOUR_H / 60.).max(16.)))
                    .left(relative(span.left / 100.))
                    .w(relative(span.width / 100.))
                    .flex()
                    .overflow_hidden()
                    .pr(px(2.))
                    .child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id(
                                "cal-event",
                                col * 100 + i,
                            ))
                            .debug_selector(|| format!("cal-event-{col}-{i}"))
                            .flex_1()
                            .min_w(px(0.))
                            .cursor_pointer()
                            // Clicking an event opens it; it must not start a
                            // create-drag on the column below.
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|_, _, _, cx| cx.stop_propagation()),
                            )
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_open {
                                    cb(&item, window, cx);
                                }
                            }))
                            .child(timed_block(
                                env, &pl.item, color, selected, compact, tiny, day, p,
                            )),
                    ),
            );
        }

        // Hour rows are purely visual now: creating happens through the
        // column's 15-min snapped pointer drag (a click = a 60-minute slot).
        let hours = (0..24).map(|hour| {
            div()
                .id(crate::calendar_ui::blocks::named_id(
                    "cal-hour",
                    col * 24 + hour,
                ))
                .h(px(HOUR_H))
                .flex_none()
                .border_t_1()
                .border_color(rgb(p.border))
                .when(!(WORK_START..WORK_END).contains(&(hour as i64)), |el| {
                    el.bg(gpui::rgba((p.text3 << 8) | 10))
                })
        });

        // Ghost preview of the active create-drag in this column.
        let ghost = self.drag.filter(|d| d.col == col).map(|d| {
            let (top_min, height_min) = d.ghost();
            div()
                .debug_selector(|| format!("cal-ghost-{col}"))
                .absolute()
                .top(px(top_min as f32 * HOUR_H / 60.))
                .h(px((height_min as f32 * HOUR_H / 60.).max(4.)))
                .left(px(1.))
                .right(px(1.))
                .rounded_sm()
                .border_1()
                .border_color(rgb(p.accent))
                .bg(rgb(p.accent_subtle))
                .opacity(0.7)
        });

        div()
            .debug_selector(|| format!("cal-col-{col}"))
            .flex_1()
            .relative()
            .min_w(px(0.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(p.border))
            .when(is_today, |el| el.bg(rgb(p.accent_subtle)))
            .when(can_create, |el| el.cursor_pointer())
            // 15-min snapped create-drag; `begin_drag` no-ops when the grid
            // is not creatable, so the handlers stay attached unconditionally.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.begin_drag(col, event.position.y.into(), cx);
                }),
            )
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.move_drag(col, event.position.y.into(), cx);
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseUpEvent, window, cx| {
                    if let Some((_, start, end)) = this.end_drag(cx)
                        && let Some(cb) = &on_create
                    {
                        cb(day, start, end, false, window, cx);
                    }
                }),
            )
            .children(hours)
            .children(blocks)
            .when_some(ghost, |el, g| el.child(g))
            .when(is_today, |el| {
                let minutes = env.now.hour() * 60 + env.now.minute();
                el.child(
                    div()
                        .debug_selector(|| format!("cal-now-{col}"))
                        .absolute()
                        .top(px(minutes as f32 * HOUR_H / 60.))
                        .h(px(1.))
                        .w_full()
                        .bg(rgb(p.danger)),
                )
            })
    }

    fn gutter(&self) -> Div {
        let p = self.env.palette();
        div()
            .debug_selector(|| "cal-gutter".into())
            .flex_none()
            .w(px(GUTTER))
            .flex()
            .flex_col()
            .relative()
            .children((1..24).map(|h| {
                div()
                    .absolute()
                    .top(px(h as f32 * HOUR_H - 10.))
                    .w_full()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .pr_1()
                    .text_right()
                    .child(format!("{:02}:00", h))
            }))
    }
}

impl gpui::Render for TimeGrid {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let days = self.days.clone();
        let mut columns: Vec<Div> = vec![self.gutter()];
        for (col, &day) in days.iter().enumerate() {
            columns.push(self.day_column(day, col, cx));
        }

        // Header, all-day row and the hour columns live inside ONE vertical
        // scroll container so every column shares the same scrollbar context
        // and stays aligned (GPUI has no position:sticky).
        div()
            .id("time-grid")
            .debug_selector(|| "time-grid".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            // Releasing the pointer outside any day column still ends the drag.
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.end_drag(cx);
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.end_drag(cx);
                }),
            )
            .child(
                div()
                    .id("cal-body")
                    .track_scroll(&self.scroll)
                    .debug_selector(|| "cal-body".into())
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(self.header(cx))
                            .child(self.all_day_row(cx))
                            .child(div().flex().h(px(24. * HOUR_H)).children(columns)),
                    ),
            )
            .text_color(rgb(p.text))
    }
}

/// The hour label of a gutter row.
pub fn hour_label(hour: u32) -> String {
    format!("{:02}:00", hour)
}
