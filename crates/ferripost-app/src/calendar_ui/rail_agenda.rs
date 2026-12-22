//! The compact "Today" agenda of Ferris rail:
//! the next events of today (and tomorrow) with time, color bar and join-link
//! button. Click jumps to the event in the calendar view.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::blocks::rail_time_label;
use crate::calendar_ui::palette::calendar_color;
use crate::calendar_ui::state::agenda_items;
use crate::calendar_ui::types::{CalendarInstance, CalendarSummary};
use crate::reader::ReaderEnv;

/// How many agenda rows the rail shows before "+ n more".
pub const MAX_ITEMS: usize = 5;

/// A rail agenda callback passing an event.
pub type AgendaEventHandler = Rc<dyn Fn(&CalendarInstance, &mut Window, &mut App)>;
/// A rail agenda callback opening a join link.
pub type JoinHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// One row of agenda data: the event, its color and an optional join link.
#[derive(Clone, Debug)]
pub struct AgendaRow {
    pub event: CalendarInstance,
    pub color: u32,
    /// Meeting address on a known service; the Join button opens it.
    pub join_url: Option<String>,
    /// Whether this row is tomorrow's (renders a "Tomorrow" divider).
    pub tomorrow: bool,
}

/// The rail agenda widget, designed to slot directly into `FerrisRail`.
pub struct RailAgenda {
    pub(crate) env: ReaderEnv,
    rows: Vec<AgendaRow>,
    hidden: usize,
    /// Hide the agenda entirely when there are no calendars.
    has_calendars: bool,
    on_open_event: Option<AgendaEventHandler>,
    on_join: Option<JoinHandler>,
    on_open_calendar: Option<crate::reader::WindowHandler>,
}

impl RailAgenda {
    /// Build the widget from the visible calendars and their events.
    pub fn new(
        env: ReaderEnv,
        calendars: &[CalendarSummary],
        events: &[CalendarInstance],
        join_links: &std::collections::HashMap<String, Option<String>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut agenda = Self {
            env,
            rows: Vec::new(),
            hidden: 0,
            has_calendars: false,
            on_open_event: None,
            on_join: None,
            on_open_calendar: None,
        };
        agenda.set_data(calendars, events, join_links, cx);
        agenda
    }

    /// Replaces the displayed data in place (the composition root refreshes
    /// the agenda from the DB without replacing the entity, so wired
    /// callbacks survive).
    pub fn set_data(
        &mut self,
        calendars: &[CalendarSummary],
        events: &[CalendarInstance],
        join_links: &std::collections::HashMap<String, Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let now = self.env.now.date_naive();
        let now_ms = self.env.now.timestamp_millis();
        let items = agenda_items(events, now, now_ms, &chrono::Local);
        let color_of = |calendar_id: i64| {
            calendars
                .iter()
                .position(|c| c.id == calendar_id)
                .map(|i| calendar_color(calendars[i].color.as_deref(), i))
                .unwrap_or(crate::calendar_ui::palette::CALENDAR_PALETTE[0])
        };
        let mut all: Vec<AgendaRow> = Vec::new();
        for e in &items.today {
            all.push(AgendaRow {
                color: color_of(e.calendar_id),
                join_url: join_links.get(&e.key).cloned().flatten(),
                event: e.clone(),
                tomorrow: false,
            });
        }
        for e in &items.tomorrow {
            all.push(AgendaRow {
                color: color_of(e.calendar_id),
                // Join is offered for today's meetings only.
                join_url: None,
                event: e.clone(),
                tomorrow: true,
            });
        }
        self.hidden = all.len().saturating_sub(MAX_ITEMS);
        all.truncate(MAX_ITEMS);
        self.rows = all;
        self.has_calendars = !calendars.is_empty();
        cx.notify();
    }

    /// Attaches (or re-attaches) the event-open callback to an existing
    /// entity — the shell re-wires callbacks when the agenda entity changes.
    pub fn set_on_open_event(
        &mut self,
        f: impl Fn(&CalendarInstance, &mut Window, &mut App) + 'static,
    ) {
        self.on_open_event = Some(Rc::new(f));
    }

    /// Attaches the join-link callback to an existing entity.
    pub fn set_on_join(&mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_join = Some(Rc::new(f));
    }

    /// Attaches the open-calendar callback to an existing entity.
    pub fn set_on_open_calendar(&mut self, f: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_open_calendar = Some(Rc::new(f));
    }

    pub fn on_open_event(
        mut self,
        f: impl Fn(&CalendarInstance, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_event = Some(Rc::new(f));
        self
    }

    pub fn on_join(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_join = Some(Rc::new(f));
        self
    }

    pub fn on_open_calendar(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open_calendar = Some(Rc::new(f));
        self
    }

    /// Whether there is anything to show.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    fn row(&self, row: &AgendaRow, index: usize, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let p = env.palette();
        let event = &row.event;
        let title = if event.summary.is_empty() {
            env.t(StringKey::CvNoTitle).to_owned()
        } else {
            event.summary.clone()
        };
        let time = rail_time_label(env, event);
        let on_open = self.on_open_event.clone();
        let on_join = self.on_join.clone();
        let event_clone = event.clone();
        let join_url = row.join_url.clone();

        div()
            .flex()
            .items_center()
            .gap_2()
            .mt_1p5()
            .child(
                div()
                    .id(crate::calendar_ui::blocks::named_id(
                        "rail-agenda-row",
                        index,
                    ))
                    .debug_selector(|| format!("rail-agenda-row-{index}"))
                    .flex()
                    .min_w(px(0.))
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_none()
                            .w(px(3.))
                            .h(px(14.))
                            .rounded_full()
                            .bg(rgb(row.color)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .fs_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text3))
                            .child(time),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .one_line()
                            .fs_md()
                            .text_color(rgb(p.text))
                            .child(title.clone()),
                    )
                    .when(event.recurring || event.pending, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .fs_xs()
                                .text_color(rgb(p.text3))
                                .child(format!(
                                    "{}{}",
                                    if event.recurring { "↻" } else { "" },
                                    if event.pending { "●" } else { "" }
                                )),
                        )
                    })
                    .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                        if let Some(cb) = &on_open {
                            cb(&event_clone, window, cx);
                        }
                    })),
            )
            .when_some(join_url, |el, url| {
                let on_join = on_join.clone();
                el.child(
                    div()
                        .id(crate::calendar_ui::blocks::named_id(
                            "rail-agenda-join",
                            index,
                        ))
                        .debug_selector(|| format!("rail-agenda-join-{index}"))
                        .flex_none()
                        .cursor_pointer()
                        .fs_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.accent))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_join {
                                cb(&url, window, cx);
                            }
                        }))
                        .child(env.t(StringKey::RailAgendaJoin)),
                )
            })
    }
}

impl gpui::Render for RailAgenda {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Without a calendar, omit the empty agenda too.
        if !self.has_calendars {
            return div().into_any_element();
        }
        let env = self.env.clone();
        let p = env.palette();
        let rows = self.rows.clone();
        let hidden = self.hidden;
        let on_open_calendar = self.on_open_calendar.clone();

        let mut children: Vec<Div> = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            // "Tomorrow" divider before the first tomorrow row.
            if row.tomorrow && (i == 0 || !rows[i - 1].tomorrow) {
                children.push(
                    div()
                        .debug_selector(|| "rail-agenda-tomorrow".into())
                        .mt_2()
                        .pt_2()
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::CvTomorrow)),
                );
            }
            children.push(self.row(row, i, cx));
        }
        if hidden > 0 {
            children.push(
                div()
                    .debug_selector(|| "rail-agenda-more".into())
                    .mt_2()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(env.fmt(StringKey::CvMore, &[("n", &hidden.to_string())])),
            );
        }

        div()
            .id("rail-agenda")
            .debug_selector(|| "rail-agenda".into())
            .flex_none()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(rgb(p.border))
            .pt_3()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(env.t(StringKey::RailAgendaHead)),
                    )
                    .child(
                        div().flex_1().flex().justify_end().child(
                            div()
                                .id("rail-agenda-open")
                                .debug_selector(|| "rail-agenda-open".into())
                                .cursor_pointer()
                                .fs_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(
                                    move |_, _: &gpui::ClickEvent, window, cx| {
                                        if let Some(cb) = &on_open_calendar {
                                            cb(window, cx);
                                        }
                                    },
                                ))
                                .child(env.t(StringKey::RailAgendaArrow)),
                        ),
                    ),
            )
            .when(rows.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "rail-agenda-none".into())
                        .mt_2()
                        .fs_xs()
                        .italic()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::RailAgendaNone)),
                )
            })
            .children(children)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    fn calendars() -> Vec<CalendarSummary> {
        vec![CalendarSummary {
            organizer: None,
            id: 1,
            account_id: 1,
            display_name: "Work".to_owned(),
            color: None,
            read_only: false,
            visible: true,
            order: 0,
            components: vec!["VEVENT".to_owned()],
        }]
    }

    /// An event running right now (so it belongs to "today").
    fn event_now(key: &str, summary: &str) -> CalendarInstance {
        let start = chrono::Local::now().timestamp_millis() - 60_000;
        CalendarInstance {
            key: key.to_owned(),
            object_id: 1,
            calendar_id: 1,
            start_utc: start,
            end_utc: start + 3_600_000,
            summary: summary.to_owned(),
            ..Default::default()
        }
    }

    #[gpui::test]
    fn no_calendars_renders_no_card(cx: &mut TestAppContext) {
        let events = vec![event_now("a:", "Standup")];
        let (_view, cx) = cx
            .add_window_view(|_, cx| RailAgenda::new(env(), &[], &events, &Default::default(), cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("rail-agenda").is_none(),
            "no agenda card (and no \"No events\") without any calendar"
        );
        assert!(cx.debug_bounds("rail-agenda-none").is_none());
    }

    #[gpui::test]
    fn set_data_refreshes_rows_and_keeps_wired_callbacks(cx: &mut TestAppContext) {
        let joins = std::collections::HashMap::from([(
            "a:".to_owned(),
            Some("https://meet.example.invalid/x".to_owned()),
        )]);
        let (view, cx) = cx.add_window_view(|_, cx| {
            RailAgenda::new(
                env(),
                &calendars(),
                &[event_now("a:", "Standup")],
                &joins,
                cx,
            )
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("rail-agenda-row-0").is_some());
        assert!(cx.debug_bounds("rail-agenda-join-0").is_some());

        // Re-wire the join callback and refresh the data IN PLACE: the
        // callback must survive the refresh (the shell re-uses the entity).
        let clicked = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = clicked.clone();
        view.update(cx, |agenda, cx| {
            agenda.set_on_join(move |url, _, _| {
                assert_eq!(url, "https://meet.example.invalid/x");
                flag.set(true);
            });
            agenda.set_data(
                &calendars(),
                &[event_now("a:", "Standup"), event_now("b:", "Review")],
                &joins,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("rail-agenda-row-1").is_some(),
            "set_data added the second row in place"
        );
        let join = cx.debug_bounds("rail-agenda-join-0").expect("join button");
        cx.simulate_click(join.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(clicked.get(), "the wired join callback survived set_data");
    }
}
