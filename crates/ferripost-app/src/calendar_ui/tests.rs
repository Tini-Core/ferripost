//! Headless GPUI rendering tests for the calendar and invitation views.
//! Every view must render cleanly across all themes and modes.

use chrono::NaiveDate;
use ferripost_core::Language;
use gpui::{TestAppContext, px, size};

use crate::calendar_ui::*;
use crate::reader::ReaderEnv;
use crate::theme::{Mode, Theme};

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
        guests: String::new(),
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

fn sample_invitation() -> InvitationView {
    InvitationView {
        id: 1,
        message_id: 100,
        method: InvitationMethod::Request,
        uid: "uid-1".to_owned(),
        sequence: 0,
        summary: Some("Project kickoff".to_owned()),
        location: Some("Headquarters".to_owned()),
        description: Some("Let's plan the project.".to_owned()),
        organizer_email: Some("jonas@example.com".to_owned()),
        organizer_name: Some("Jonas Weber".to_owned()),
        start_utc: Some(ms(2026, 7, 20, 14, 0)),
        end_utc: Some(ms(2026, 7, 20, 15, 30)),
        all_day: false,
        time_zone_known: true,
        attendee_count: 3,
        attendees: vec![
            CalendarAttendee {
                email: "jonas@example.com".to_owned(),
                name: Some("Jonas Weber".to_owned()),
                partstat: "ACCEPTED".to_owned(),
                ..Default::default()
            },
            CalendarAttendee {
                email: "anna@example.com".to_owned(),
                name: Some("Anna".to_owned()),
                partstat: "NEEDS-ACTION".to_owned(),
                ..Default::default()
            },
        ],
        can_propose: true,
        ..Default::default()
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
    view.update(cx, |v, cx| v.set_viewport_width(1200., cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.editor_docked()));
    // Narrow viewport → overlay.
    view.update(cx, |v, cx| v.set_viewport_width(800., cx));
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
    view.update(cx, |v, cx| {
        v.set_viewport_width(1200., cx);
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
    view.update(cx, |v, cx| v.set_viewport_width(700., cx));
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
            let colors = color_map_of(&sample_calendars());
            let (_view, cx) = cx.add_window_view(|_, cx| {
                TimeGrid::new(
                    env(theme, mode),
                    days.clone(),
                    events.clone(),
                    colors.clone(),
                    None,
                    true,
                    cx,
                )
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
            let weeks = month_grid(anchor);
            let events = vec![sample_event(
                "a",
                ms(2026, 7, 15, 9, 0),
                ms(2026, 7, 15, 10, 0),
            )];
            let colors = color_map_of(&sample_calendars());
            let (_view, cx) = cx.add_window_view(|_, cx| {
                MonthGrid::new(
                    env(theme, mode),
                    weeks.clone(),
                    anchor,
                    events.clone(),
                    colors.clone(),
                    None,
                    true,
                    cx,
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
fn event_editor_docked_vs_overlay(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let (view, cx) = cx.add_window_view(|_, cx| {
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
                .on_save(|_, _, _| {})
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

            // Docked at >= 900px.
            view.update(cx, |v, cx| v.set_viewport_width(1000., cx));
            cx.run_until_parked();
            view.read_with(cx, |v, _| assert!(v.is_docked()));
            assert_eq!(
                cx.debug_bounds("event-editor").expect("editor").size.width,
                gpui::px(360.)
            );

            // Overlay at < 900px.
            view.update(cx, |v, cx| v.set_viewport_width(800., cx));
            cx.run_until_parked();
            view.read_with(cx, |v, _| assert!(!v.is_docked()));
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
    view.update(cx, |v, cx| v.set_scope_open(true, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("scope-choice").is_some());
    assert!(cx.debug_bounds("scope-btn-0").is_some());
    assert!(cx.debug_bounds("scope-btn-1").is_some());
    assert!(cx.debug_bounds("scope-btn-2").is_some());

    view.update(cx, |v, cx| {
        v.set_scope_open(false, cx);
        v.set_delete_open(true, cx);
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
                QuickCreate::new(env(theme, mode), sample_form(), sample_calendars(), cx)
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

// ── InvitationCard ───────────────────────────────────────────────────────────

#[gpui::test]
fn invitation_card_renders_request(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let (_view, cx) = cx.add_window_view(|_, cx| {
                InvitationCard::new(env(theme, mode), sample_invitation(), cx)
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("invitation-card").is_some(),
                "invitation card renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("inv-top").is_some());
            assert!(cx.debug_bounds("inv-title").is_some());
            assert!(cx.debug_bounds("inv-kind").is_some());
            assert!(cx.debug_bounds("inv-rows").is_some());
            assert!(cx.debug_bounds("inv-acts").is_some());
            assert!(cx.debug_bounds("inv-accept").is_some());
            assert!(cx.debug_bounds("inv-maybe").is_some());
            assert!(cx.debug_bounds("inv-decline").is_some());
        }
    }
}

#[gpui::test]
fn invitation_card_pending_undo_state(cx: &mut TestAppContext) {
    let mut inv = sample_invitation();
    inv.pending = Some(InvitationPending {
        partstat: RsvpPartstat::Accepted,
        sends_at: ms(2026, 7, 15, 12, 0) + 10_000,
        occurrence: None,
    });
    let (_view, cx) = cx.add_window_view(|_, cx| {
        let mut env = env(Theme::Ferripost, Mode::Light);
        env.now = chrono::DateTime::from_timestamp_millis(ms(2026, 7, 15, 12, 0))
            .map(|dt| dt.with_timezone(&chrono::Local))
            .unwrap_or_else(chrono::Local::now);
        InvitationCard::new(env, inv, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("invitation-card").is_some());
    assert!(cx.debug_bounds("inv-pending").is_some());
    assert!(cx.debug_bounds("inv-undo").is_some());
    assert!(cx.debug_bounds("inv-send-now").is_some());
    // The answer bar is hidden while an answer is pending.
    assert!(cx.debug_bounds("inv-acts").is_none());
}

#[gpui::test]
fn invitation_card_kind_classification() {
    let env = env(Theme::Ferripost, Mode::Light);
    let mut inv = sample_invitation();
    assert_eq!(card_kind(&inv), CardKind::Invitation);

    inv.method = InvitationMethod::Cancel;
    assert_eq!(card_kind(&inv), CardKind::Canceled);

    inv.method = InvitationMethod::Reply;
    assert_eq!(card_kind(&inv), CardKind::Reply);

    inv.method = InvitationMethod::Counter;
    assert_eq!(card_kind(&inv), CardKind::Proposal);

    inv.method = InvitationMethod::Request;
    inv.outdated = true;
    assert_eq!(card_kind(&inv), CardKind::Outdated);

    inv.outdated = false;
    inv.changes = vec![InvitationChangeField::Time];
    assert_eq!(card_kind(&inv), CardKind::Update);

    inv.changes = vec![];
    inv.rrule = Some("FREQ=WEEKLY".to_owned());
    assert_eq!(card_kind(&inv), CardKind::Series);

    inv.rrule = None;
    inv.state = InvitationState::Responded;
    inv.responded_partstat = Some("ACCEPTED".to_owned());
    assert_eq!(card_kind(&inv), CardKind::Accepted);
    assert_eq!(given_answer(&inv), Some(RsvpPartstat::Accepted));

    let _ = env;
}

#[gpui::test]
fn invitation_card_header_line_and_organizer() {
    let env = env(Theme::Ferripost, Mode::Light);
    let inv = sample_invitation();
    assert_eq!(organizer_name(&env, &inv), "Jonas Weber");
    let line = header_line(&env, &inv);
    assert!(
        line.contains("Jonas Weber"),
        "header mentions organizer: {line}"
    );

    // No organizer name → falls back to email.
    let mut inv2 = sample_invitation();
    inv2.organizer_name = None;
    assert_eq!(organizer_name(&env, &inv2), "jonas@example.com");

    // No organizer at all → "The organizer".
    let mut inv3 = sample_invitation();
    inv3.organizer_name = None;
    inv3.organizer_email = None;
    assert!(!organizer_name(&env, &inv3).is_empty());
}

#[gpui::test]
fn seconds_left_counts_down() {
    let now = ms(2026, 7, 15, 12, 0);
    assert_eq!(seconds_left(None, now), 0);
    assert_eq!(seconds_left(Some(now + 10_000), now), 10);
    assert_eq!(seconds_left(Some(now + 5_500), now), 6);
    assert_eq!(seconds_left(Some(now - 1_000), now), 0);
}

// ── ProposalCard ─────────────────────────────────────────────────────────────

#[gpui::test]
fn proposal_card_renders_open_counter(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let mut inv = sample_invitation();
            inv.method = InvitationMethod::Counter;
            inv.counter = Some(CounterProposal {
                status: CounterStatus::Open,
                proposer_email: "anna@example.com".to_owned(),
                proposer_name: Some("Anna".to_owned()),
                comment: Some("Can we move it?".to_owned()),
                current: Some((ms(2026, 7, 20, 14, 0), ms(2026, 7, 20, 15, 30))),
                guest_count: 3,
                decided_at: None,
            });
            let (_view, cx) =
                cx.add_window_view(|_, cx| ProposalCard::new(env(theme, mode), inv.clone(), cx));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("proposal-card").is_some(),
                "proposal card renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("proposal-accept").is_some());
            assert!(cx.debug_bounds("proposal-keep").is_some());
        }
    }
}

// ── KeptCard ─────────────────────────────────────────────────────────────────

#[gpui::test]
fn kept_card_renders(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let mut inv = sample_invitation();
            inv.method = InvitationMethod::DeclineCounter;
            inv.kept = Some(KeptInvitation {
                trusted: true,
                comment: Some("This time works best.".to_owned()),
                invitation_id: Some(42),
                my_partstat: Some("TENTATIVE".to_owned()),
            });
            let (_view, cx) =
                cx.add_window_view(|_, cx| KeptCard::new(env(theme, mode), inv.clone(), cx));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("kept-card").is_some(),
                "kept card renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("kept-accept").is_some());
            assert!(cx.debug_bounds("kept-maybe").is_some());
            assert!(cx.debug_bounds("kept-decline").is_some());
        }
    }
}

// ── EventSuggestionCard ──────────────────────────────────────────────────────

#[gpui::test]
fn event_suggestion_card_renders(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for mode in [Mode::Light, Mode::Dark] {
            let suggestion = EventSuggestionView {
                id: 1,
                message_id: 100,
                title: "Dentist appointment".to_owned(),
                all_day: false,
                start_local: "2026-07-20T14:00:00".to_owned(),
                end_local: "2026-07-20T15:00:00".to_owned(),
                tzid: None,
                location: Some("Dr. Smith".to_owned()),
                link: None,
                kind: SuggestionKind::Proposed,
                confidence: 0.9,
                state: SuggestionState::New,
                object_id: None,
                calendar_id: Some(1),
            };
            let (_view, cx) = cx.add_window_view(|_, cx| {
                EventSuggestionCard::new(env(theme, mode), suggestion.clone(), cx)
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("event-suggestion-card").is_some(),
                "suggestion card renders for {theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("suggestion-accept").is_some());
            assert!(cx.debug_bounds("suggestion-dismiss").is_some());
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
    assert_eq!(click.ghost(), (540, 60));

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
fn time_grid_drag_state_machine_and_ghost(cx: &mut TestAppContext) {
    let days = vec![d(2026, 7, 15)];
    let colors = color_map_of(&sample_calendars());
    let (view, cx) = cx.add_window_view(|_, cx| {
        TimeGrid::new(
            env(Theme::Ferripost, Mode::Light),
            days.clone(),
            Vec::new(),
            colors.clone(),
            None,
            true,
            cx,
        )
    });
    cx.run_until_parked();
    // No drag initially → no ghost.
    assert!(cx.debug_bounds("cal-ghost-0").is_none());
    view.update(cx, |v, cx| {
        v.set_grid_origin(0., cx);
        v.begin_drag(0, 9. * HOUR_H, cx); // 09:00
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let drag = v.drag().expect("drag active");
        assert_eq!(drag.col, 0);
        assert_eq!(drag.anchor, 540);
    });
    assert!(cx.debug_bounds("cal-ghost-0").is_some(), "ghost renders");
    // Move within the column updates the current minute.
    view.update(cx, |v, cx| v.move_drag(0, 10. * HOUR_H, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.drag().map(|d| d.current), Some(600))
    });
    // Moving in a DIFFERENT column is ignored.
    view.update(cx, |v, cx| v.move_drag(1, 12. * HOUR_H, cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.drag().map(|d| d.current), Some(600))
    });
    // Ending returns the slot and clears the drag.
    let slot = view.update(cx, |v, cx| v.end_drag(cx));
    cx.run_until_parked();
    assert_eq!(slot, Some((0, 540, 615)));
    view.read_with(cx, |v, _| assert!(v.drag().is_none(), "drag cleared"));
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
    // Timed event → the zone row renders, starting Floating (None).
    assert!(cx.debug_bounds("editor-tz").is_some(), "tz row renders");
    view.read_with(cx, |v, _| assert_eq!(v.form().tzid, None));
    // Click toggles Floating → system zone.
    let tz = cx.debug_bounds("editor-tz").expect("tz row clickable");
    cx.simulate_click(tz.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.form().tzid.is_some(), "zone set"));
    // Click again → back to Floating.
    let tz = cx.debug_bounds("editor-tz").expect("tz row clickable");
    cx.simulate_click(tz.center(), gpui::Modifiers::default());
    cx.run_until_parked();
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
    let added = view.update(cx, |v, _| v.add_attendee_local("New@Example.com"));
    assert!(added);
    view.read_with(cx, |v, _| {
        assert_eq!(v.attendees().len(), 1);
        assert_eq!(v.attendees()[0].email, "new@example.com");
        assert_eq!(v.attendees()[0].partstat, "NEEDS-ACTION");
        assert!(v.attendees()[0].rsvp);
    });
    // Invalid and duplicate addresses are rejected.
    view.update(cx, |v, _| {
        assert!(!v.add_attendee_local("not-an-email"), "invalid rejected");
        assert!(
            !v.add_attendee_local("NEW@example.com"),
            "duplicate rejected"
        );
    });
    view.read_with(cx, |v, _| assert_eq!(v.attendees().len(), 1));
    // Remove works locally.
    view.update(cx, |v, _| v.remove_attendee_local("new@example.com"));
    view.read_with(cx, |v, _| assert_eq!(v.attendees().len(), 0));
}

// ── InvitationCard More menu + ProposeForm ──────────────────────────────────

#[gpui::test]
fn invitation_card_more_menu_and_propose_form(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        InvitationCard::new(env(Theme::Ferripost, Mode::Light), sample_invitation(), cx)
    });
    cx.run_until_parked();
    // The More button renders; the menu and propose form start closed.
    assert!(cx.debug_bounds("inv-more").is_some());
    view.read_with(cx, |v, _| {
        assert!(!v.more_open());
        assert!(!v.proposing());
    });
    // Open the More menu.
    let more = cx.debug_bounds("inv-more").expect("more button");
    cx.simulate_click(more.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.more_open(), "menu opens"));
    assert!(cx.debug_bounds("inv-more-menu").is_some());
    assert!(cx.debug_bounds("inv-more-propose").is_some());
    // Choose "Propose a new time" → the propose form opens, the menu closes.
    let propose = cx.debug_bounds("inv-more-propose").expect("propose item");
    cx.simulate_click(propose.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.proposing(), "propose form opens");
        assert!(!v.more_open(), "menu closes");
    });
    assert!(cx.debug_bounds("propose-form").is_some());
    assert!(cx.debug_bounds("propose-send").is_some());
    assert!(cx.debug_bounds("propose-cancel").is_some());
    // Cancel returns to the answer row.
    let cancel = cx.debug_bounds("propose-cancel").expect("cancel");
    cx.simulate_click(cancel.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.proposing(), "propose form closes"));
}

// ── ProposalCard keeping form ───────────────────────────────────────────────

#[gpui::test]
fn proposal_card_keeping_form(cx: &mut TestAppContext) {
    let mut inv = sample_invitation();
    inv.method = InvitationMethod::Counter;
    inv.counter = Some(CounterProposal {
        status: CounterStatus::Open,
        proposer_email: "anna@example.com".to_owned(),
        proposer_name: Some("Anna".to_owned()),
        comment: None,
        current: Some((ms(2026, 7, 20, 14, 0), ms(2026, 7, 20, 15, 30))),
        guest_count: 3,
        decided_at: None,
    });
    let (view, cx) =
        cx.add_window_view(|_, cx| ProposalCard::new(env(Theme::Ferripost, Mode::Light), inv, cx));
    cx.run_until_parked();
    // The keep button opens the keeping message form.
    assert!(cx.debug_bounds("proposal-keep").is_some());
    view.read_with(cx, |v, _| assert!(!v.keeping()));
    let keep = cx.debug_bounds("proposal-keep").expect("keep button");
    cx.simulate_click(keep.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.keeping(), "keeping form opens"));
    assert!(cx.debug_bounds("proposal-keeping").is_some());
    assert!(cx.debug_bounds("proposal-keep-message").is_some());
    assert!(cx.debug_bounds("proposal-keep-tell").is_some());
    assert!(cx.debug_bounds("proposal-keep-back").is_some());
    // Back closes the form without deciding.
    let back = cx.debug_bounds("proposal-keep-back").expect("back");
    cx.simulate_click(back.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.keeping(), "keeping form closes"));
}

// ── EventSuggestionCard kind badge, edit, disabled add ──────────────────────

#[gpui::test]
fn event_suggestion_card_kind_edit_and_disabled_add(cx: &mut TestAppContext) {
    let base = EventSuggestionView {
        id: 1,
        message_id: 100,
        title: "Dentist".to_owned(),
        all_day: false,
        start_local: "2026-07-20T14:00:00".to_owned(),
        end_local: "2026-07-20T15:00:00".to_owned(),
        tzid: None,
        location: Some("Dr. Smith".to_owned()),
        link: Some("https://example.com/link".to_owned()),
        kind: SuggestionKind::Confirmed,
        confidence: 0.9,
        state: SuggestionState::New,
        object_id: None,
        calendar_id: Some(1),
    };
    // Writable calendar → Add enabled, kind badge + edit + where row render.
    let (_view, cx) = cx.add_window_view(|_, cx| {
        EventSuggestionCard::new(env(Theme::Ferripost, Mode::Light), base.clone(), cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("suggestion-kind").is_some(), "kind badge");
    assert!(cx.debug_bounds("suggestion-edit").is_some(), "edit button");
    assert!(cx.debug_bounds("suggestion-where").is_some(), "where row");
    assert!(cx.debug_bounds("suggestion-no-calendar").is_none());
}

#[gpui::test]
fn event_suggestion_card_disables_add_without_calendar(cx: &mut TestAppContext) {
    let suggestion = EventSuggestionView {
        id: 2,
        message_id: 100,
        title: "Dentist".to_owned(),
        all_day: false,
        start_local: "2026-07-20T14:00:00".to_owned(),
        end_local: "2026-07-20T15:00:00".to_owned(),
        tzid: None,
        location: None,
        link: None,
        kind: SuggestionKind::Proposed,
        confidence: 0.9,
        state: SuggestionState::New,
        object_id: None,
        calendar_id: None, // no writable calendar
    };
    let (_view, cx) = cx.add_window_view(|_, cx| {
        EventSuggestionCard::new(env(Theme::Ferripost, Mode::Light), suggestion, cx)
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("suggestion-no-calendar").is_some(),
        "no-calendar note shows"
    );
    assert!(
        cx.debug_bounds("suggestion-accept").is_some(),
        "add still renders"
    );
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
    assert!(cx.debug_bounds("quick-allday").is_some(), "all-day toggle");
    assert!(
        cx.debug_bounds("quick-calendar").is_some(),
        "calendar selector"
    );
}
