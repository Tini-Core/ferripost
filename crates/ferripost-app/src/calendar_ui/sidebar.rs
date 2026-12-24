//! The calendar sidebar: mini
//! month for navigation and the calendar legend with visibility and color
//! choice, plus the Declined Vault link.

use crate::chrome::sidebar::tooltip_for;
use crate::corners::Corners as _;
use crate::icons::{IconKind, icon};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use chrono::{Datelike, NaiveDate};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::blocks::named_id;
use crate::calendar_ui::calendar_sheet::nav_button;
use crate::calendar_ui::dates::{add_months, month_grid, view_days};
use crate::calendar_ui::format::{month_year, weekday_short_upper};
use crate::calendar_ui::palette::{CALENDAR_PALETTE, calendar_color, parse_hex_color};
use crate::calendar_ui::state::{CalendarState, CalendarViewMode};
use crate::calendar_ui::types::CalendarSummary;
use crate::reader::ReaderEnv;
use crate::ui_kit::Look;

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

    fn look(&self) -> Look {
        Look::new(self.env.theme, self.env.palette())
    }

    fn account_name(&self, account_id: i64) -> &str {
        self.account_names
            .iter()
            .find(|(id, _)| *id == account_id)
            .map(|(_, n)| n.as_str())
            .unwrap_or("")
    }

    fn mini_month(&self, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.look();
        let p = look.palette;
        let state = &self.state;
        let anchor = state.anchor_date;
        let month = add_months(anchor.with_day(1).unwrap_or(anchor), self.shown_offset);
        let weeks = month_grid(month);
        let today = env.now.date_naive();
        let in_view = if state.mode == CalendarViewMode::Month {
            Vec::new()
        } else {
            view_days(state.mode, anchor)
        };

        let row = || div().flex().gap(px(1.));
        let cell = || {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .fs_xs()
        };
        let names = weeks[0].iter().map(|day| {
            let name: String = weekday_short_upper(env.lang, *day)
                .chars()
                .take(2)
                .collect();
            cell()
                .py(px(2.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text3))
                .child(name)
        });
        let days = weeks.iter().enumerate().map(|(w, week)| {
            row().children(
                week.iter()
                    .enumerate()
                    .map(|(d, &day)| {
                        let i = w * 7 + d;
                        let is_today = day == today;
                        let color = if day == anchor {
                            p.on_accent
                        } else if is_today {
                            p.accent
                        } else if day.month() != month.month() {
                            p.text3
                        } else {
                            p.text
                        };
                        cell()
                            .id(named_id("mini-day", i))
                            .debug_selector(move || format!("mini-day-{i}"))
                            .h(px(26.))
                            .text_color(rgb(color))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .when(is_today, |el| {
                                el.font_weight(FontWeight::SEMIBOLD)
                                    .border_color(rgb(p.accent))
                            })
                            .map(|el| {
                                if day == anchor {
                                    el.bg(rgb(p.accent))
                                } else if in_view.contains(&day) {
                                    el.bg(rgb(p.selected))
                                } else {
                                    el.hover(|el| el.bg(rgb(p.selected)))
                                }
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |sidebar, _, window, cx| {
                                if let Some(select) = &sidebar.on_select_day {
                                    select(day, window, cx);
                                }
                            }))
                            .child(day.day().to_string())
                    })
                    .collect::<Vec<_>>(),
            )
        });
        let days: Vec<Div> = days.collect();

        div()
            .debug_selector(|| "cal-mini".into())
            .pt(px(12.))
            .px(px(18.))
            .pb(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .mb(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .fs_md()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(one_line(month_year(env.lang, month))),
                    )
                    .child(
                        nav_button("mini-prev", "‹", look)
                            .on_click(cx.listener(|sidebar, _, _, cx| sidebar.page_month(-1, cx))),
                    )
                    .child(
                        nav_button("mini-next", "›", look)
                            .on_click(cx.listener(|sidebar, _, _, cx| sidebar.page_month(1, cx))),
                    ),
            )
            .child(row().children(names.collect::<Vec<_>>()))
            .child(div().flex().flex_col().gap(px(1.)).children(days))
    }

    /// `None` goes back to the color of the server.
    fn pick_color(
        &mut self,
        id: i64,
        color: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picking = None;
        cx.notify();
        if let Some(pick) = self.on_pick_color.clone() {
            pick(id, color.map(|c| format!("#{c:06x}")), window, cx);
        }
    }

    /// The colors to choose from, below the row of the calendar.
    fn color_picker(&self, id: i64, active: Option<u32>, cx: &mut Context<Self>) -> Div {
        let look = self.look();
        let p = look.palette;
        let swatches: Vec<_> = CALENDAR_PALETTE
            .iter()
            .enumerate()
            .map(|(i, &color)| {
                let on = active == Some(color);
                div()
                    .p(px(1.))
                    .border_2()
                    .border_color(if on {
                        gpui::Hsla::from(rgb(p.text))
                    } else {
                        gpui::transparent_black()
                    })
                    .child(
                        div()
                            .id(named_id("cal-swatch", i))
                            .debug_selector(move || format!("cal-swatch-{i}"))
                            .size(px(18.))
                            .bg(rgb(color))
                            .cursor_pointer()
                            .on_click(cx.listener(move |sidebar, _, window, cx| {
                                sidebar.pick_color(id, Some(color), window, cx);
                            })),
                    )
            })
            .collect();
        let default = self.env.t(StringKey::CvColorDefault);
        div()
            .debug_selector(|| "cal-swatch-row".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(3.))
            .mt(px(4.))
            .ml(px(22.))
            .children(swatches)
            .child(
                look.text_button("cal-swatch-default", default)
                    .ml(px(3.))
                    .on_click(cx.listener(move |sidebar, _, window, cx| {
                        sidebar.pick_color(id, None, window, cx);
                    })),
            )
    }

    fn calendar_row(&self, cal: &CalendarSummary, index: usize, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let look = self.look();
        let p = look.palette;
        let id = cal.id;
        let chosen = self
            .state
            .color_overrides
            .get(&id)
            .and_then(|c| c.as_deref());
        let color = chosen
            .and_then(parse_hex_color)
            .unwrap_or_else(|| calendar_color(cal.color.as_deref(), index));
        let visible = self.state.is_visible(id);
        let picking = self.picking == Some(id);

        div()
            .debug_selector(move || format!("cal-row-{id}"))
            .px(px(18.))
            .py(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id(named_id("cal-check", id as usize))
                            .debug_selector(move || format!("cal-check-{id}"))
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |sidebar, _, window, cx| {
                                if let Some(toggle) = &sidebar.on_toggle_visible {
                                    toggle(id, window, cx);
                                }
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(12.))
                                    .border(px(1.5))
                                    .border_color(rgb(color))
                                    .when(visible, |el| el.bg(rgb(color))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .fs_md()
                                    .line_tight()
                                    .text_color(rgb(if visible { p.text } else { p.text3 }))
                                    .child(one_line(cal.display_name.clone())),
                            ),
                    )
                    .when(cal.read_only, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(look.small())
                                .border_1()
                                .border_color(rgb(p.border))
                                .fs_xs()
                                .line_tight()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.text2))
                                .child(env.t(StringKey::CalReadOnly)),
                        )
                    })
                    .child(
                        div()
                            .id(named_id("cal-swatch-btn", id as usize))
                            .debug_selector(move || format!("cal-swatch-btn-{id}"))
                            .flex_none()
                            .size(px(12.))
                            .corner_full()
                            .bg(rgb(color))
                            .cursor_pointer()
                            .tooltip(tooltip_for(
                                env.t(StringKey::CvColor).to_owned(),
                                None,
                                env.lang,
                            ))
                            .on_click(cx.listener(move |sidebar, _, _, cx| {
                                sidebar.toggle_picking(id, cx);
                            })),
                    ),
            )
            .when(picking, |el| {
                el.child(self.color_picker(id, Some(color), cx))
            })
    }
}

impl gpui::Render for CalendarSidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let look = self.look();
        let p = look.palette;
        let declined_open = self.state.declined_open;

        // The colors count over all calendars, not per account.
        let mut groups: Vec<(i64, Vec<(usize, &CalendarSummary)>)> = Vec::new();
        for (i, cal) in self.calendars.iter().enumerate() {
            match groups.iter_mut().find(|(id, _)| *id == cal.account_id) {
                Some((_, list)) => list.push((i, cal)),
                None => groups.push((cal.account_id, vec![(i, cal)])),
            }
        }
        let named = groups.len() > 1;
        let mut group_views: Vec<Div> = Vec::new();
        for (account, mut list) in groups {
            list.sort_by_key(|(_, cal)| cal.order);
            let name = self.account_name(account).to_owned();
            let mut group = div();
            if named && !name.is_empty() {
                group = group.child(
                    div()
                        .px(px(18.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .fs_xs()
                        .text_color(rgb(p.text2))
                        .child(name),
                );
            }
            for (i, cal) in list {
                group = group.child(self.calendar_row(cal, i, cx));
            }
            group_views.push(group);
        }

        let label = |text: &'static str| {
            div()
                .fs_sm()
                .line_tight()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(text)
        };
        let section = || div().border_t_1().border_color(rgb(p.border));
        let refresh = if self.syncing {
            env.t(StringKey::CalSyncing).to_owned()
        } else {
            format!("↻ {}", env.t(StringKey::CalRefresh))
        };
        let syncing = self.syncing;
        let declined = (self.declined_count > 0).then(|| {
            let count = self.declined_count.to_string();
            section().px(px(18.)).py(px(8.)).child(
                div()
                    .id("declined-link")
                    .debug_selector(|| "declined-link".into())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(4.))
                    .fs_md()
                    .text_color(rgb(p.text))
                    .when(declined_open, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .cursor_pointer()
                    .on_click(cx.listener(move |sidebar, _, window, cx| {
                        let act = if declined_open {
                            &sidebar.on_close_declined
                        } else {
                            &sidebar.on_open_declined
                        };
                        if let Some(act) = act {
                            act(window, cx);
                        }
                    }))
                    .child(icon(IconKind::Trash, 16., rgb(p.text2)))
                    .child(env.fmt(StringKey::DcEntry, &[("n", &count)])),
            )
        });

        div()
            .id("calendar-sidebar")
            .debug_selector(|| "calendar-sidebar".into())
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(p.sidebar()))
            .child(
                div()
                    .debug_selector(|| "cal-sidebar-head".into())
                    .flex_none()
                    .pt(px(9.))
                    .px(px(18.))
                    .pb(px(7.))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .child(label(env.t(StringKey::CvHead))),
            )
            .child(
                div()
                    .id("cal-sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.mini_month(cx))
                    .child(
                        section()
                            .py(px(8.))
                            .child(label(env.t(StringKey::CvCalendars)).px(px(18.)).pb(px(4.)))
                            .when(self.calendars.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(18.))
                                        .py(px(4.))
                                        .fs_sm()
                                        .italic()
                                        .text_color(rgb(p.text3))
                                        .child(env.t(StringKey::CvNoCalendars)),
                                )
                            })
                            .children(group_views),
                    )
                    .children(declined),
            )
            .child(
                section()
                    .debug_selector(|| "cal-sidebar-foot".into())
                    .flex()
                    .flex_none()
                    .px(px(18.))
                    .py(px(8.))
                    .child(
                        look.text_button("cal-refresh", &refresh)
                            .when(!syncing, |el| {
                                el.on_click(cx.listener(|sidebar, _, window, cx| {
                                    if let Some(refresh) = &sidebar.on_refresh {
                                        refresh(window, cx);
                                    }
                                }))
                            }),
                    ),
            )
    }
}
