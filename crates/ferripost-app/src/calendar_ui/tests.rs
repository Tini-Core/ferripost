//! Headless GPUI rendering tests for the calendar and invitation views.
//! Every view must render cleanly across all themes and modes.

use chrono::NaiveDate;
use ferripost_core::Language;
use gpui::{TestAppContext, px, size};

use crate::calendar_ui::*;
use crate::reader::ReaderEnv;
use crate::theme::{Mode, Theme};

fn grid_data(days: Vec<NaiveDate>, events: Vec<CalendarInstance>) -> GridData {
    GridData {
        days,
        events,
        colors: color_map_of(&sample_calendars()),
        selected_key: None,
        can_create: true,
    }
}

fn env(theme: Theme, mode: Mode) -> ReaderEnv {
    ReaderEnv::new(theme, mode, Language::En)
}

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("valid date")
}

fn ms(y: i32, mo: u32, day: u32, h: u32, mi: u32) -> i64 {
    NaiveDate::from_ymd_opt(y, mo, day)
        .and_then(|d| d.and_hms_opt(h, mi, 0))
        .map(|dt| dt.and_utc().timestamp_millis())
        .expect("valid datetime")
}

fn sample_event(key: &str, start: i64, end: i64) -> CalendarInstance {
    CalendarInstance {
        key: key.to_owned(),
        object_id: 1,
        calendar_id: 1,
        start_utc: start,
        end_utc: end,
        summary: format!("Event {key}"),
        ..Default::default()
    }
}

fn sample_calendars() -> Vec<CalendarSummary> {
    vec![
        CalendarSummary {
            organizer: None,
            id: 1,
            account_id: 1,
            display_name: "Work".to_owned(),
            color: None,
            read_only: false,
            visible: true,
            order: 0,
            components: vec!["VEVENT".to_owned()],
        },
        CalendarSummary {
            organizer: None,
            id: 2,
            account_id: 1,
            display_name: "Personal".to_owned(),
            color: Some("#3F6B4F".to_owned()),
            read_only: true,
            visible: true,
            order: 1,
            components: vec!["VEVENT".to_owned()],
        },
    ]
}

fn sample_state() -> CalendarState {
    CalendarState::new(d(2026, 7, 15))
}

fn sample_form() -> EventForm {
    EventForm {
        summary: "Team sync".to_owned(),
        location: "Room 4".to_owned(),
        description: "Weekly sync".to_owned(),
        conference: "https://meet.example.com/abc".to_owned(),
        all_day: false,
        start_date: d(2026, 7, 15),
        start_time: "09:00".to_owned(),
        end_date: d(2026, 7, 15),
        end_time: "10:00".to_owned(),
        tzid: None,
        calendar_id: Some(1),
        rec: NO_RECURRENCE,
        rec_custom: None,
        alarm: AlarmChoice::Minutes(15),
        transparency: Transparency::Opaque,
    }
}

// ── CalendarSheet ────────────────────────────────────────────────────────────

#[gpui::test]
fn calendar_sheet_renders_day_week_month(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            for view_mode in [
                CalendarViewMode::Day,
                CalendarViewMode::Week,
                CalendarViewMode::Month,
            ] {
                let mut state = sample_state();
                state.set_mode(view_mode);
                let (view, cx) = cx.add_window_view(|_, cx| {
                    CalendarSheet::new(
                        env(theme, mode),
                        state.clone(),
                        sample_calendars(),
                        vec![],
                        true,
                        false,
                        false,
                        cx,
                    )
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("calendar-sheet").is_some(),
                    "sheet renders for {theme:?} {mode:?} {view_mode:?}"
                );
                assert!(cx.debug_bounds("cal-toolbar").is_some());
                assert!(cx.debug_bounds("cal-title").is_some());
                assert!(cx.debug_bounds("cal-prev").is_some());
                assert!(cx.debug_bounds("cal-next").is_some());
                assert!(cx.debug_bounds("cal-today").is_some());
                assert!(cx.debug_bounds("cal-new").is_some());
                assert!(cx.debug_bounds("cal-seg").is_some());
                let _ = view;
            }
        }
    }
}

#[gpui::test]
fn calendar_sheet_shows_declined_list(cx: &mut TestAppContext) {
    let mut state = sample_state();
    state.open_declined();
    let declined = vec![DeclinedEvent {
        id: 1,
        uid: "uid-1".to_owned(),
        summary: Some("Declined meeting".to_owned()),
        organizer_email: Some("boss@example.com".to_owned()),
        start_utc: Some(ms(2026, 7, 20, 10, 0)),
        end_utc: Some(ms(2026, 7, 20, 11, 0)),
        declined_at: ms(2026, 7, 14, 9, 0),
        ..Default::default()
    }];
    let (_view, cx) = cx.add_window_view(|_, cx| {
        CalendarSheet::new(
            env(Theme::Ferripost, Mode::Light),
            state,
            sample_calendars(),
            declined,
            true,
            true,
            false,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("declined-list").is_some());
    assert!(cx.debug_bounds("dc-head").is_some());
    assert!(cx.debug_bounds("dc-back").is_some());
    assert!(cx.debug_bounds("dc-row-0").is_some());
}

#[gpui::test]
fn calendar_sheet_editor_docking_threshold(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSheet::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            true,
            false,
            false,
            cx,
        )
    });
    cx.run_until_parked();
    // Wide viewport → docked.
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.editor_docked()));
    // Narrow viewport → overlay.
    cx.simulate_resize(size(px(800.), px(800.)));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.editor_docked()));
}

// ── CalendarSidebar ──────────────────────────────────────────────────────────

#[gpui::test]
fn calendar_sidebar_renders_mini_month_and_calendars(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let (_view, cx) = cx.add_window_view(|_, cx| {
                CalendarSidebar::new(
                    env(theme, mode),
                    sample_state(),
                    sample_calendars(),
                    vec![(1, "Work account".to_owned())],
                    2,
                    cx,
                )
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("calendar-sidebar").is_some(),
                "sidebar renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("cal-mini").is_some());
            assert!(cx.debug_bounds("mini-prev").is_some());
            assert!(cx.debug_bounds("mini-next").is_some());
            assert!(cx.debug_bounds("cal-row-1").is_some());
            assert!(cx.debug_bounds("cal-row-2").is_some());
            assert!(cx.debug_bounds("declined-link").is_some());
        }
    }
}

#[gpui::test]
fn calendar_sidebar_pages_month(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSidebar::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            0,
            cx,
        )
    });
    cx.run_until_parked();
    view.update(cx, |v, cx| v.page_month(1, cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.page_month(-1, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("cal-mini").is_some());
}

#[gpui::test]
fn calendar_sidebar_resets_shown_offset_when_anchor_changes(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSidebar::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            0,
            cx,
        )
    });
    cx.run_until_parked();
    // Page the mini-month away from the anchor.
    view.update(cx, |v, cx| {
        v.page_month(1, cx);
        v.page_month(1, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.shown_offset, 2));
    // A new anchor day resets the paging.
    let mut state = sample_state();
    state.set_anchor(d(2026, 8, 3));
    view.update(cx, |v, cx| v.set_state(state.clone(), cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.shown_offset, 0, "anchor change resets paging")
    });
    // Re-setting the SAME anchor keeps the paging.
    view.update(cx, |v, cx| v.page_month(1, cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.set_state(state, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.shown_offset, 1, "same anchor keeps paging")
    });
}

#[gpui::test]
fn calendar_sidebar_color_picker_toggles(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSidebar::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            0,
            cx,
        )
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.picking, None));
    view.update(cx, |v, cx| v.toggle_picking(1, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.picking, Some(1)));
    assert!(cx.debug_bounds("cal-swatch-row").is_some());
    // Toggling the same calendar closes the picker.
    view.update(cx, |v, cx| v.toggle_picking(1, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.picking, None));
}

#[gpui::test]
fn calendar_sidebar_refresh_footer_and_declined_badge(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSidebar::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            3,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("cal-refresh").is_some(),
        "refresh footer renders"
    );
    assert!(
        cx.debug_bounds("declined-link").is_some(),
        "declined badge renders"
    );
    // Syncing state swaps the label and disables the button.
    view.update(cx, |v, cx| v.set_syncing(true, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.syncing));
    // The declined count is updatable (drives the badge visibility).
    view.update(cx, |v, cx| v.set_declined_count(0, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.declined_count, 0));
    view.update(cx, |v, cx| v.set_declined_count(5, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.declined_count, 5));
}

#[gpui::test]
fn calendar_sheet_no_account_onboarding(cx: &mut TestAppContext) {
    let (_view, cx) = cx.add_window_view(|_, cx| {
        let mut sheet = CalendarSheet::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            Vec::new(), // no calendars
            vec![],
            false,
            false,
            false,
            cx,
        );
        sheet.set_no_account(true, cx);
        sheet
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("cal-no-account").is_some(),
        "onboarding renders"
    );
    assert!(
        cx.debug_bounds("cal-open-settings").is_some(),
        "open-settings button renders"
    );
}

#[gpui::test]
fn calendar_sheet_docked_editor_keeps_grid_visible(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSheet::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            true,
            false,
            false,
            cx,
        )
    });
    cx.run_until_parked();
    // Open the editor for a new event and dock it (wide viewport).
    cx.simulate_resize(size(px(1200.), px(800.)));
    view.update(cx, |v, cx| {
        v.edit(sample_form(), None, false, cx);
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("cal-body-docked").is_some(),
        "docked layout"
    );
    assert!(cx.debug_bounds("event-editor").is_some(), "editor renders");
    assert!(
        cx.debug_bounds("cal-grid-slot").is_some(),
        "grid stays visible beside the docked editor"
    );
    // Narrow viewport → overlay layout.
    cx.simulate_resize(size(px(700.), px(800.)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("cal-body-overlay").is_some(),
        "overlay layout"
    );
}

// ── RailAgenda ───────────────────────────────────────────────────────────────

#[gpui::test]
fn rail_agenda_renders_today_and_tomorrow(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let now = d(2026, 7, 15);
            let events = vec![
                sample_event("a", ms(2026, 7, 15, 14, 0), ms(2026, 7, 15, 15, 0)),
                sample_event("b", ms(2026, 7, 16, 9, 0), ms(2026, 7, 16, 10, 0)),
            ];
            let mut join_links = std::collections::HashMap::new();
            join_links.insert(
                "a:".to_owned(),
                Some("https://meet.example.com/x".to_owned()),
            );
            let (_view, cx) = cx.add_window_view(|_, cx| {
                let mut env = env(theme, mode);
                env.now = chrono::DateTime::from_timestamp_millis(ms(2026, 7, 15, 12, 0))
                    .map(|dt| dt.with_timezone(&chrono::Local))
                    .unwrap_or_else(chrono::Local::now);
                let _ = now;
                RailAgenda::new(env, &sample_calendars(), &events, &join_links, cx)
                    .on_open_calendar(|_, _| {})
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("rail-agenda").is_some(),
                "rail agenda renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("rail-agenda-row-0").is_some());
            assert!(cx.debug_bounds("rail-agenda-open").is_some());
        }
    }
}

#[gpui::test]
fn rail_agenda_empty_state(cx: &mut TestAppContext) {
    let (_view, cx) = cx.add_window_view(|_, cx| {
        RailAgenda::new(
            env(Theme::Ferripost, Mode::Light),
            &sample_calendars(),
            &[],
            &std::collections::HashMap::new(),
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("rail-agenda").is_some());
    assert!(cx.debug_bounds("rail-agenda-none").is_some());
}

// ── TimeGrid ─────────────────────────────────────────────────────────────────

#[gpui::test]
fn time_grid_renders_day_and_week(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let days = vec![d(2026, 7, 15)];
            let events = vec![
                sample_event("a", ms(2026, 7, 15, 9, 0), ms(2026, 7, 15, 10, 0)),
                sample_event("b", ms(2026, 7, 15, 9, 30), ms(2026, 7, 15, 11, 0)),
            ];
            let (_view, cx) = cx.add_window_view(|_, _| {
                TimeGrid::new(env(theme, mode), grid_data(days.clone(), events.clone()))
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("time-grid").is_some(),
                "time grid renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("cal-head").is_some());
            assert!(cx.debug_bounds("cal-allday").is_some());
            assert!(cx.debug_bounds("cal-body").is_some());
            assert!(cx.debug_bounds("cal-col-0").is_some());
        }
    }
}

// ── MonthGrid ────────────────────────────────────────────────────────────────

#[gpui::test]
fn month_grid_renders_weeks_and_chips(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let anchor = d(2026, 7, 15);
            let events = vec![sample_event(
                "a",
                ms(2026, 7, 15, 9, 0),
                ms(2026, 7, 15, 10, 0),
            )];
            let (_view, cx) = cx.add_window_view(|_, _| {
                MonthGrid::new(
                    env(theme, mode),
                    grid_data(month_grid(anchor).concat(), events.clone()),
                    anchor,
                )
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("month-grid").is_some(),
                "month grid renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("cal-month-head").is_some());
            assert!(cx.debug_bounds("cal-month-body").is_some());
        }
    }
}

// ── EventEditor ──────────────────────────────────────────────────────────────

#[gpui::test]
fn event_editor_renders(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let (_view, cx) = cx.add_window_view(|_, cx| {
                EventEditor::new(
                    env(theme, mode),
                    sample_form(),
                    sample_calendars(),
                    vec![CalendarAttendee {
                        email: "anna@example.com".to_owned(),
                        name: Some("Anna".to_owned()),
                        partstat: "ACCEPTED".to_owned(),
                        ..Default::default()
                    }],
                    None,
                    false,
                    true,
                    true,
                    cx,
                )
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("event-editor").is_some(),
                "editor renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("editor-heading").is_some());
            assert!(cx.debug_bounds("attendees-list").is_some());
            assert!(cx.debug_bounds("recurrence-freq").is_some());
            assert!(cx.debug_bounds("editor-save").is_some());
            assert!(cx.debug_bounds("editor-close").is_some());
        }
    }
}

#[gpui::test]
fn event_editor_scope_choice_and_delete_dialog(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            env(Theme::Ferripost, Mode::Light),
            sample_form(),
            sample_calendars(),
            vec![],
            Some(1),
            false,
            true,
            true,
            cx,
        )
    });
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| v.request_delete(window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("scope-choice").is_some());
    assert!(cx.debug_bounds("scope-btn-0").is_some());
    assert!(cx.debug_bounds("scope-btn-1").is_some());
    assert!(cx.debug_bounds("scope-btn-2").is_some());

    view.update_in(cx, |v, window, cx| {
        v.close_prompt(cx);
        v.delete_with_scope(None, window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("delete-dialog").is_some());
    assert!(cx.debug_bounds("delete-confirm").is_some());
    assert!(cx.debug_bounds("delete-cancel").is_some());
}

#[gpui::test]
fn quick_create_renders(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let (_view, cx) = cx.add_window_view(|_, cx| {
                QuickCreate::new(
                    env(theme, mode),
                    sample_form(),
                    sample_calendars(),
                    gpui::Bounds::default(),
                    cx,
                )
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("quick-create").is_some(),
                "quick create renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("quick-save").is_some());
            assert!(cx.debug_bounds("quick-more").is_some());
            assert!(cx.debug_bounds("quick-cancel").is_some());
        }
    }
}

// ── TimeGrid drag (15-min snap + ghost) ─────────────────────────────────────

#[gpui::test]
fn time_grid_snap_minutes_and_drag_slot() {
    // snap_minutes floors to the 15-minute grid and clamps to the day.
    assert_eq!(snap_minutes(0.), 0);
    assert_eq!(snap_minutes(7.), 0);
    assert_eq!(snap_minutes(15.), 15);
    assert_eq!(snap_minutes(23.), 15);
    assert_eq!(snap_minutes(60.), 60);
    assert_eq!(snap_minutes(1439.), 1425);
    assert_eq!(snap_minutes(5000.), 1425, "clamped to 1440 - SNAP_MIN");
    assert_eq!(snap_minutes(f32::NAN), 0, "non-finite snaps to 0");

    // A plain click (anchor == current) makes a 60-minute slot.
    let click = Drag {
        col: 0,
        anchor: 540,
        current: 540,
    };
    assert_eq!(click.slot(), (540, 600));

    // A downward drag spans anchor..=current plus one snap step.
    let down = Drag {
        col: 0,
        anchor: 540,
        current: 600,
    };
    assert_eq!(down.slot(), (540, 615));

    // An upward drag normalizes start/end.
    let up = Drag {
        col: 1,
        anchor: 600,
        current: 540,
    };
    assert_eq!(up.slot(), (540, 615));

    // A drag near midnight clamps the end to the day.
    let late = Drag {
        col: 0,
        anchor: 1425,
        current: 1425,
    };
    assert_eq!(late.slot(), (1425, 1440));
}

#[gpui::test]
fn dragging_over_the_time_grid_marks_a_slot(cx: &mut TestAppContext) {
    let days = vec![d(2026, 7, 15), d(2026, 7, 16)];
    let (grid, cx) = cx.add_window_view(|_, _| {
        TimeGrid::new(
            env(Theme::Ferripost, Mode::Light),
            grid_data(days, Vec::new()),
        )
    });
    let slots = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let created = slots.clone();
    cx.update(|_, cx| {
        cx.subscribe(&grid, move |_, event, _| {
            if let GridEvent::Create(slot) = event {
                created
                    .borrow_mut()
                    .push((slot.day, slot.start_min, slot.end_min));
            }
        })
        .detach();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("cal-ghost-1").is_none());

    // The first hours are scrolled away, so the place is taken from the column.
    let column = cx.debug_bounds("cal-col-1").expect("second day");
    let at = |hour: f32| gpui::point(column.center().x, column.top() + px(hour * HOUR_H + 1.));
    let none = gpui::Modifiers::default();
    cx.simulate_mouse_down(at(10.), gpui::MouseButton::Left, none);
    cx.simulate_mouse_move(at(11.), gpui::MouseButton::Left, none);
    assert!(
        cx.debug_bounds("cal-ghost-1").is_some(),
        "marked while dragging"
    );
    cx.simulate_mouse_up(at(11.), gpui::MouseButton::Left, none);
    cx.simulate_click(at(13.), none);
    let day = d(2026, 7, 16);
    assert_eq!(*slots.borrow(), [(day, 600, 675), (day, 780, 840)]);
    grid.read_with(cx, |grid, _| assert!(grid.drag().is_none()));
}

// ── EventEditor tzid + attendees ────────────────────────────────────────────

#[gpui::test]
fn event_editor_tzid_row_toggles(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            env(Theme::Ferripost, Mode::Light),
            sample_form(), // timed, tzid: None
            sample_calendars(),
            vec![],
            None,
            false,
            false,
            true,
            cx,
        )
    });
    cx.run_until_parked();
    // An event without a zone differs from the system, so the row shows.
    view.read_with(cx, |v, _| assert_eq!(v.form().tzid, None));
    let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
        let at = cx.debug_bounds(id).expect("drawn").center();
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
    };
    click(cx, "event-zone");
    click(cx, "event-zone-1");
    let zone = view.read_with(cx, |v, _| v.form().tzid.clone());
    assert!(zone.is_some(), "a zone is chosen");
    click(cx, "event-zone");
    click(cx, "event-zone-0");
    view.read_with(cx, |v, _| {
        assert_eq!(v.form().tzid, None, "back to floating")
    });
}

#[gpui::test]
fn event_editor_description_enter_inserts_newline(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            env(Theme::Ferripost, Mode::Light),
            sample_form(),
            sample_calendars(),
            vec![],
            None,
            false, // read_only
            false, // recurring
            true,  // organizer_is_me
            cx,
        )
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.form().description, "Weekly sync"));
    // Focus the description field (index 2) and press Enter.
    let desc = cx.debug_bounds("event-text-2").expect("description field");
    cx.simulate_click(desc.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.form().description,
            "Weekly sync\n",
            "Enter inserts a newline"
        )
    });
}

#[gpui::test]
fn event_editor_renders_parsed_attendees(cx: &mut TestAppContext) {
    let attendees = vec![
        CalendarAttendee {
            email: "anna@example.com".to_owned(),
            name: Some("Anna".to_owned()),
            role: "REQ-PARTICIPANT".to_owned(),
            partstat: "ACCEPTED".to_owned(),
            rsvp: true,
        },
        CalendarAttendee {
            email: "bob@example.com".to_owned(),
            name: None,
            role: "OPT-PARTICIPANT".to_owned(),
            partstat: "NEEDS-ACTION".to_owned(),
            rsvp: true,
        },
    ];
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            env(Theme::Ferripost, Mode::Light),
            sample_form(),
            sample_calendars(),
            attendees,
            Some(1),
            false,
            false,
            true,
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("attendees-list").is_some());
    assert!(cx.debug_bounds("attendee-chip-0").is_some());
    assert!(cx.debug_bounds("attendee-chip-1").is_some());
    view.read_with(cx, |v, _| assert_eq!(v.attendees().len(), 2));
}

#[gpui::test]
fn event_editor_add_and_remove_attendee(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            env(Theme::Ferripost, Mode::Light),
            sample_form(),
            sample_calendars(),
            vec![],
            None,
            false, // read_only
            false, // recurring
            true,  // organizer_is_me
            cx,
        )
    });
    cx.run_until_parked();
    // An editable organizer sees the add input even with no guests yet.
    assert!(
        cx.debug_bounds("attendee-add").is_some(),
        "add input renders"
    );
    view.read_with(cx, |v, _| assert_eq!(v.attendees().len(), 0));
    // Add a valid attendee (lowercased, NEEDS-ACTION, RSVP).
    view.update(cx, |v, _| v.add_guest("new@example.com", None));
    view.read_with(cx, |v, _| {
        assert_eq!(v.attendees().len(), 1);
        assert_eq!(v.attendees()[0].email, "new@example.com");
        assert_eq!(v.attendees()[0].partstat, "NEEDS-ACTION");
        assert!(v.attendees()[0].rsvp);
    });
    view.read_with(cx, |v, _| {
        assert!(v.is_taken(AddressTarget::Guests, "new@example.com"));
        assert!(!v.is_taken(AddressTarget::Guests, "other@example.com"));
    });
    view.read_with(cx, |v, _| assert_eq!(v.attendees().len(), 1));
    // Remove works locally.
    view.update(cx, |v, cx| v.remove_guest("new@example.com", cx));
    view.read_with(cx, |v, _| assert_eq!(v.attendees().len(), 0));
}

// ── CalendarSheet quick-create popover ──────────────────────────────────────

#[gpui::test]
fn calendar_sheet_quick_create_popover(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        CalendarSheet::new(
            env(Theme::Ferripost, Mode::Light),
            sample_state(),
            sample_calendars(),
            vec![],
            true,
            false,
            false,
            cx,
        )
    });
    cx.run_until_parked();
    // No popover before a slot is created.
    assert!(cx.debug_bounds("quick-create").is_none());
    // Opening the quick-create popover for a draft renders it over the grid.
    view.update(cx, |v, cx| v.open_quick(sample_form(), cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("quick-create").is_some(),
        "quick-create popover renders"
    );
    assert!(cx.debug_bounds("quick-title").is_some(), "editable title");
    assert!(cx.debug_bounds("quick-save").is_some());
    assert!(
        cx.debug_bounds("quick-more").is_some(),
        "More… opens the editor"
    );
    assert!(cx.debug_bounds("quick-cancel").is_some());
    assert!(cx.debug_bounds("event-all-day").is_some(), "all-day toggle");
    assert!(
        cx.debug_bounds("event-calendar").is_some(),
        "calendar selector"
    );
}
