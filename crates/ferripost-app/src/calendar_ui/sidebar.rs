//! The calendar sidebar: mini
//! month for navigation and the calendar legend with visibility and color
//! choice, plus the Declined Vault link.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use chrono::{Datelike, NaiveDate};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::dates::{add_months, month_grid, view_days};
use crate::calendar_ui::format::{month_year, weekday_short_upper};
use crate::calendar_ui::palette::{CALENDAR_PALETTE, calendar_color, parse_hex_color};
use crate::calendar_ui::state::{CalendarState, CalendarViewMode};
use crate::calendar_ui::types::CalendarSummary;
use crate::reader::ReaderEnv;
use crate::theme::Palette;

/// A sidebar callback passing a calendar ID.
pub type CalIdHandler = Rc<dyn Fn(i64, &mut Window, &mut App)>;
/// A sidebar callback passing a calendar ID and a color (`None` = default).
pub type CalColorHandler = Rc<dyn Fn(i64, Option<String>, &mut Window, &mut App)>;
/// A sidebar callback passing a day.
pub type DayHandler = Rc<dyn Fn(NaiveDate, &mut Window, &mut App)>;

/// The interactive mini-month + calendar list sidebar.
pub struct CalendarSidebar {
    pub(crate) env: ReaderEnv,
    state: CalendarState,
    /// The displayed month can be paged independently of the anchor.
    pub(crate) shown_offset: i64,
    /// Which calendar's color picker is open.
    pub(crate) picking: Option<i64>,
    pub(crate) calendars: Vec<CalendarSummary>,
    pub(crate) account_names: Vec<(i64, String)>,
    pub(crate) declined_count: usize,
    /// Any account is currently connecting/syncing (drives the footer label).
    pub(crate) syncing: bool,
    on_select_day: Option<DayHandler>,
    on_toggle_visible: Option<CalIdHandler>,
    on_pick_color: Option<CalColorHandler>,
    on_open_declined: Option<crate::reader::WindowHandler>,
    on_close_declined: Option<crate::reader::WindowHandler>,
    on_refresh: Option<crate::reader::WindowHandler>,
}

impl CalendarSidebar {
    pub fn new(
        env: ReaderEnv,
        state: CalendarState,
        calendars: Vec<CalendarSummary>,
        account_names: Vec<(i64, String)>,
        declined_count: usize,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            state,
            shown_offset: 0,
            picking: None,
            calendars,
            account_names,
            declined_count,
            syncing: false,
            on_select_day: None,
            on_toggle_visible: None,
            on_pick_color: None,
            on_open_declined: None,
            on_close_declined: None,
            on_refresh: None,
        }
    }

    pub fn on_select_day(mut self, f: impl Fn(NaiveDate, &mut Window, &mut App) + 'static) -> Self {
        self.on_select_day = Some(Rc::new(f));
        self
    }

    pub fn on_toggle_visible(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle_visible = Some(Rc::new(f));
        self
    }

    pub fn on_pick_color(
        mut self,
        f: impl Fn(i64, Option<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_pick_color = Some(Rc::new(f));
        self
    }

    pub fn on_open_declined(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open_declined = Some(Rc::new(f));
        self
    }

    pub fn on_close_declined(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close_declined = Some(Rc::new(f));
        self
    }

    pub fn on_refresh(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_refresh = Some(Rc::new(f));
        self
    }

    /// Wire the color handler after construction (the composition root builds
    /// the sidebar before the shell can supply callbacks).
    pub fn set_on_pick_color(
        &mut self,
        f: impl Fn(i64, Option<String>, &mut Window, &mut App) + 'static,
    ) {
        self.on_pick_color = Some(Rc::new(f));
    }

    pub fn set_on_toggle_visible(&mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) {
        self.on_toggle_visible = Some(Rc::new(f));
    }

    pub fn set_on_open_declined(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_open_declined = Some(Rc::new(f));
    }

    pub fn set_on_close_declined(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_close_declined = Some(Rc::new(f));
    }

    pub fn set_on_refresh(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_refresh = Some(Rc::new(f));
    }

    /// Update the Declined-list count badge.
    pub fn set_declined_count(&mut self, count: usize, cx: &mut Context<Self>) {
        self.declined_count = count;
        cx.notify();
    }

    /// Update the account sync state driving the footer button label.
    pub fn set_syncing(&mut self, syncing: bool, cx: &mut Context<Self>) {
        self.syncing = syncing;
        cx.notify();
    }

    /// Replace the state snapshot. Paging the mini-month resets whenever the
    /// anchor day changes (the displayed month follows the anchor again).
    pub fn set_state(&mut self, state: CalendarState, cx: &mut Context<Self>) {
        if state.anchor_date != self.state.anchor_date {
            self.shown_offset = 0;
        }
        self.state = state;
        cx.notify();
    }

    /// Page the mini-month.
    pub fn page_month(&mut self, dir: i64, cx: &mut Context<Self>) {
        self.shown_offset += dir;
        cx.notify();
    }

    /// Toggle a color picker.
    pub fn toggle_picking(&mut self, calendar_id: i64, cx: &mut Context<Self>) {
        self.picking = if self.picking == Some(calendar_id) {
            None
        } else {
            Some(calendar_id)
        };
        cx.notify();
    }

    fn account_name(&self, account_id: i64) -> &str {
        self.account_names
            .iter()
            .find(|(id, _)| *id == account_id)
            .map(|(_, n)| n.as_str())
            .unwrap_or("")
    }

    fn mini_month(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let state = &self.state;
        let anchor = state.anchor_date;
        let first_of_month =
            NaiveDate::from_ymd_opt(anchor.year(), anchor.month(), 1).unwrap_or(anchor);
        let month_date = add_months(first_of_month, self.shown_offset);
        let weeks = month_grid(month_date);
        let today = env.now.date_naive();
        let in_view: std::collections::HashSet<NaiveDate> = if state.mode == CalendarViewMode::Month
        {
            std::collections::HashSet::new()
        } else {
            view_days(state.mode, anchor).into_iter().collect()
        };

        let weekday_header: Vec<Div> = weeks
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
                            .child(
                                weekday_short_upper(env.lang, d)
                                    .chars()
                                    .take(2)
                                    .collect::<String>(),
                            )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut week_rows: Vec<Div> = Vec::new();
        for (wi, week) in weeks.iter().enumerate() {
            let mut cells: Vec<Div> = Vec::new();
            for (di, &d) in week.iter().enumerate() {
                let is_today = d == today;
                let outside = d.month() != month_date.month();
                let inview = state.mode != CalendarViewMode::Month && in_view.contains(&d);
                let is_anchor = d == anchor;
                let on_select = self.on_select_day.clone();
                let idx = wi * 7 + di;
                cells.push(
                    div()
                        .flex_1()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .fs_xs()
                        .rounded_full()
                        .when(is_today, |el| {
                            el.border_1()
                                .border_color(rgb(p.accent))
                                .text_color(rgb(p.accent))
                        })
                        .when(is_anchor && !is_today, |el| {
                            el.bg(rgb(p.selected)).text_color(rgb(p.accent))
                        })
                        .when(outside, |el| el.text_color(rgb(p.text3)).opacity(0.5))
                        .when(!outside && !is_today && !is_anchor, |el| {
                            el.text_color(rgb(p.text))
                        })
                        .when(inview && !is_anchor && !is_today, |el| {
                            el.bg(rgb(p.accent_subtle))
                        })
                        .child(
                            div()
                                .id(crate::calendar_ui::blocks::named_id("mini-day", idx))
                                .debug_selector(|| format!("mini-day-{idx}"))
                                .cursor_pointer()
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_select {
                                            cb(d, window, cx);
                                        }
                                    },
                                ))
                                .child(d.day().to_string()),
                        ),
                );
            }
            week_rows.push(div().flex().gap_0p5().children(cells));
        }

        div()
            .debug_selector(|| "cal-mini".into())
            .px_4()
            .pt_3()
            .pb_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .mb_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .one_line()
                            .fs_md()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(month_year(env.lang, month_date)),
                    )
                    .child(
                        div()
                            .id("mini-prev")
                            .debug_selector(|| "mini-prev".into())
                            .cursor_pointer()
                            .px_1()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(
                                |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                                    this.page_month(-1, cx);
                                },
                            ))
                            .child("‹"),
                    )
                    .child(
                        div()
                            .id("mini-next")
                            .debug_selector(|| "mini-next".into())
                            .cursor_pointer()
                            .px_1()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(
                                |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                                    this.page_month(1, cx);
                                },
                            ))
                            .child("›"),
                    ),
            )
            .child(div().flex().gap_0p5().children(weekday_header))
            .child(div().flex().flex_col().gap_0p5().mt_1().children(week_rows))
    }

    fn calendar_row(
        &self,
        cal: &CalendarSummary,
        index: usize,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let env = &self.env;
        let state = &self.state;
        let color = state
            .color_overrides
            .get(&cal.id)
            .and_then(|c| c.as_deref())
            .and_then(parse_hex_color)
            .unwrap_or_else(|| calendar_color(cal.color.as_deref(), index));
        let visible = state.is_visible(cal.id);
        let picking = self.picking == Some(cal.id);
        let on_toggle = self.on_toggle_visible.clone();
        let on_color = self.on_pick_color.clone();
        let cal_id = cal.id;

        // The active swatch follows the user's override when set, otherwise
        // the server/default color.
        let active_hex = state
            .color_overrides
            .get(&cal.id)
            .and_then(|c| c.as_deref())
            .or(cal.color.as_deref())
            .and_then(parse_hex_color);
        let swatch_row = picking.then(|| {
            let mut swatches: Vec<Div> = Vec::new();
            for (i, &c) in CALENDAR_PALETTE.iter().enumerate() {
                let on_color = on_color.clone();
                let hex = format!("#{c:06x}");
                let is_on = active_hex == Some(c);
                swatches.push(
                    div().child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id("cal-swatch", i))
                            .debug_selector(|| format!("cal-swatch-{i}"))
                            .w(px(16.))
                            .h(px(16.))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(rgb(c))
                            .when(is_on, |el| el.border_2().border_color(rgb(p.focus)))
                            .on_click(cx.listener(
                                move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                                    if let Some(cb) = &on_color {
                                        cb(cal_id, Some(hex.clone()), window, cx);
                                    }
                                    // Choosing a swatch closes the picker.
                                    this.picking = None;
                                    cx.notify();
                                },
                            )),
                    ),
                );
            }
            let on_default = on_color.clone();
            div()
                .debug_selector(|| "cal-swatch-row".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .mt_1()
                .ml_6()
                .children(swatches)
                .child(
                    div()
                        .id("cal-swatch-default")
                        .debug_selector(|| "cal-swatch-default".into())
                        .cursor_pointer()
                        .fs_xs()
                        .text_color(rgb(p.accent))
                        .on_click(cx.listener(
                            move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_default {
                                    cb(cal_id, None, window, cx);
                                }
                                this.picking = None;
                                cx.notify();
                            },
                        ))
                        .child(env.t(StringKey::CvColorDefault)),
                )
        });

        div()
            .debug_selector(|| format!("cal-row-{}", cal.id))
            .px_4()
            .py_1p5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id(
                                "cal-check",
                                cal.id as usize,
                            ))
                            .debug_selector(|| format!("cal-check-{}", cal.id))
                            .flex_none()
                            .w(px(14.))
                            .h(px(14.))
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border_strong))
                            .cursor_pointer()
                            .when(visible, |el| el.bg(rgb(color)).border_color(rgb(color)))
                            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                                if let Some(cb) = &on_toggle {
                                    cb(cal_id, window, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .one_line()
                            .fs_md()
                            .text_color(rgb(if visible { p.text } else { p.text3 }))
                            .child(cal.display_name.clone()),
                    )
                    .when(cal.read_only, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .fs_xs()
                                .text_color(rgb(p.text3))
                                .border_1()
                                .border_color(rgb(p.border))
                                .rounded_sm()
                                .px_1()
                                .child(env.t(StringKey::CalReadOnly)),
                        )
                    })
                    .child(
                        div()
                            .id(crate::calendar_ui::blocks::named_id(
                                "cal-swatch-btn",
                                cal.id as usize,
                            ))
                            .debug_selector(|| format!("cal-swatch-btn-{}", cal.id))
                            .flex_none()
                            .w(px(14.))
                            .h(px(14.))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(rgb(color))
                            .when(picking, |el| el.border_2().border_color(rgb(p.focus)))
                            .on_click(cx.listener(
                                move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                                    this.toggle_picking(cal_id, cx);
                                },
                            )),
                    ),
            )
            .when_some(swatch_row, |el, row| el.child(row))
    }
}

impl gpui::Render for CalendarSidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let env = self.env.clone();
        let state = self.state.clone();
        let calendars = self.calendars.clone();
        let declined_count = self.declined_count;
        let declined_open = state.declined_open;

        // Group calendars by account, sorted by order.
        let mut groups: Vec<(i64, Vec<(usize, CalendarSummary)>)> = Vec::new();
        for (i, cal) in calendars.iter().enumerate() {
            match groups.iter_mut().find(|(id, _)| *id == cal.account_id) {
                Some((_, list)) => list.push((i, cal.clone())),
                None => groups.push((cal.account_id, vec![(i, cal.clone())])),
            }
        }
        for (_, list) in groups.iter_mut() {
            list.sort_by_key(|(_, c)| c.order);
        }
        let group_count = groups.len();

        let mut group_views: Vec<Div> = Vec::new();
        for (account_id, list) in &groups {
            let name = self.account_name(*account_id).to_owned();
            let mut rows: Vec<Div> = Vec::new();
            for (i, cal) in list {
                rows.push(self.calendar_row(cal, *i, p, cx));
            }
            group_views.push(
                div()
                    .when(group_count > 1 && !name.is_empty(), |el| {
                        el.child(
                            div()
                                .px_4()
                                .pt_2()
                                .fs_xs()
                                .text_color(rgb(p.text3))
                                .child(name.clone()),
                        )
                    })
                    .children(rows),
            );
        }

        let on_open_declined = self.on_open_declined.clone();
        let on_close_declined = self.on_close_declined.clone();
        let on_refresh = self.on_refresh.clone();
        let syncing = self.syncing;

        div()
            .id("calendar-sidebar")
            .debug_selector(|| "calendar-sidebar".into())
            .flex()
            .flex_col()
            .h_full()
            .w_full()
            .bg(rgb(p.sidebar()))
            .child(
                div()
                    .debug_selector(|| "cal-sidebar-head".into())
                    .flex_none()
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .px_4()
                    .py_2()
                    .fs_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::CvHead)),
            )
            .child(
                div()
                    .id("cal-sidebar-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(self.mini_month(p, cx))
                    .child(
                        div()
                            .border_t_1()
                            .border_color(rgb(p.border))
                            .py_2()
                            .child(
                                div()
                                    .px_4()
                                    .pb_1()
                                    .fs_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text3))
                                    .child(env.t(StringKey::CvCalendars)),
                            )
                            .when(calendars.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px_4()
                                        .py_1()
                                        .fs_md()
                                        .italic()
                                        .text_color(rgb(p.text3))
                                        .child(env.t(StringKey::CvNoCalendars)),
                                )
                            })
                            .children(group_views),
                    )
                    .when(declined_count > 0, |el| {
                        el.child(
                            div()
                                .border_t_1()
                                .border_color(rgb(p.border))
                                .px_4()
                                .py_2()
                                .child(
                                    div()
                                        .id("declined-link")
                                        .debug_selector(|| "declined-link".into())
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .cursor_pointer()
                                        .fs_md()
                                        .text_color(rgb(if declined_open {
                                            p.accent
                                        } else {
                                            p.text2
                                        }))
                                        .on_click(cx.listener(
                                            move |_, _: &gpui::ClickEvent, window, cx| {
                                                if declined_open {
                                                    if let Some(cb) = &on_close_declined {
                                                        cb(window, cx);
                                                    }
                                                } else if let Some(cb) = &on_open_declined {
                                                    cb(window, cx);
                                                }
                                            },
                                        ))
                                        .child("🗑")
                                        .child(env.fmt(
                                            StringKey::DcEntry,
                                            &[("n", &declined_count.to_string())],
                                        )),
                                ),
                        )
                    }),
            )
            // Footer: manual refresh with the account sync state.
            .child(
                div()
                    .debug_selector(|| "cal-sidebar-foot".into())
                    .flex_none()
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .px_4()
                    .py_2()
                    .child(
                        div()
                            .id("cal-refresh")
                            .debug_selector(|| "cal-refresh".into())
                            .cursor_pointer()
                            .fs_xs()
                            .text_color(rgb(if syncing { p.text3 } else { p.accent }))
                            .when(!syncing, |el| {
                                el.on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_refresh {
                                            cb(window, cx);
                                        }
                                    },
                                ))
                            })
                            .child(if syncing {
                                env.t(StringKey::CalSyncing).to_owned()
                            } else {
                                format!("↻ {}", env.t(StringKey::CalRefresh))
                            }),
                    ),
            )
    }
}
