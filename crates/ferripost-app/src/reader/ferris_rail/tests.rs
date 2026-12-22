use std::cell::Cell;
use std::rc::Rc;

use super::*;
use crate::calendar_ui::{CalendarInstance, CalendarSummary, RailAgenda};
use crate::theme::{Mode, Theme};
use ferripost_core::Language;
use gpui::TestAppContext;

fn env() -> ReaderEnv {
    ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
}

fn data() -> FerrisRailData {
    FerrisRailData {
        pose: FerrisPose::Awake,
        status: FerrisStatus::Quiet,
        drafts: vec![
            RailDraft {
                name: "Anna".to_owned(),
                excerpt: "thanks for the proposal".to_owned(),
                reply: false,
            },
            RailDraft {
                name: "Ben".to_owned(),
                excerpt: "see you Tuesday".to_owned(),
                reply: true,
            },
        ],
        open_tasks: vec![
            RailTask {
                id: 1,
                title: "Send proposal".to_owned(),
                due_date: Some("2020-01-01".to_owned()),
            },
            RailTask {
                id: 2,
                title: "Book flight".to_owned(),
                due_date: None,
            },
        ],
        task_count: 4,
        waiting: vec![
            RailWaiting {
                to_addr: "clara@example.com".to_owned(),
                days_waiting: 0,
            },
            RailWaiting {
                to_addr: "dan@example.com".to_owned(),
                days_waiting: 3,
            },
        ],
        waiting_count: 2,
        voice_note: "me@example.com".to_owned(),
    }
}

fn sample_calendars() -> Vec<CalendarSummary> {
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
fn event_now() -> CalendarInstance {
    let start = chrono::Local::now().timestamp_millis() - 60_000;
    CalendarInstance {
        key: "1:".to_owned(),
        object_id: 1,
        calendar_id: 1,
        start_utc: start,
        end_utc: start + 3_600_000,
        summary: "Standup".to_owned(),
        ..Default::default()
    }
}

#[test]
fn ferris_pose_follows_composer_state_and_key_status() {
    assert_eq!(
        rail_ferris_pose("listening", Some(true)),
        FerrisPose::Listen
    );
    assert_eq!(
        rail_ferris_pose("transcribing", Some(true)),
        FerrisPose::Scan
    );
    assert_eq!(rail_ferris_pose("drafting", Some(true)), FerrisPose::Scan);
    assert_eq!(rail_ferris_pose("idle", Some(false)), FerrisPose::Asleep);
    assert_eq!(rail_ferris_pose("idle", None), FerrisPose::Awake);
    assert_eq!(rail_ferris_pose("idle", Some(true)), FerrisPose::Awake);
}

#[gpui::test]
fn ferris_rail_renders_all_sections(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| FerrisRail::new(env(), data(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("ferris-rail").is_some());
    assert!(cx.debug_bounds("rail-drafts").is_some());
    assert!(cx.debug_bounds("rail-tasks").is_some());
    // No agenda entity set: no agenda card.
    assert!(cx.debug_bounds("rail-agenda").is_none());
    assert!(cx.debug_bounds("rail-waiting").is_some());
    assert!(cx.debug_bounds("rail-voice-footer").is_some());
    assert!(cx.debug_bounds("ferris-rail-collapse").is_some());
    // The parent owns the column width, including after a resize.
    assert_eq!(
        cx.debug_bounds("ferris-rail").expect("rail").size.width,
        cx.update(|window, _| window.viewport_size().width)
    );
    view.read_with(cx, |_, _| {});
}

#[gpui::test]
fn ferris_rail_renders_the_agenda_inside_between_tasks_and_waiting(cx: &mut TestAppContext) {
    let (_view, cx) = cx.add_window_view(|_, cx| {
        let mut rail = FerrisRail::new(env(), data(), cx);
        let agenda = cx.new(|cx| {
            RailAgenda::new(
                env(),
                &sample_calendars(),
                &[event_now()],
                &Default::default(),
                cx,
            )
        });
        rail.set_rail_agenda(Some(agenda), cx);
        rail
    });
    cx.run_until_parked();
    let rail = cx.debug_bounds("ferris-rail").expect("rail");
    let agenda = cx
        .debug_bounds("rail-agenda")
        .expect("agenda rendered inside the rail");
    let tasks = cx.debug_bounds("rail-tasks").expect("tasks");
    let waiting = cx.debug_bounds("rail-waiting").expect("waiting");
    assert!(
        agenda.origin.y >= tasks.origin.y,
        "the agenda sits below the tasks section"
    );
    assert!(
        agenda.origin.y < waiting.origin.y,
        "the agenda sits above the waiting section"
    );
    assert!(
        rail.contains(&agenda.origin),
        "the agenda is inside the rail's bounds (not pushed off the bottom)"
    );
}

#[gpui::test]
fn ferris_rail_collapse_button_routes_to_the_shell(cx: &mut TestAppContext) {
    // The rail no longer collapses itself to a mismatched 44px strip: the
    // header button asks the shell to collapse the whole pane to its 28px
    // PaneStrip (`on_toggle`).
    let toggled = Rc::new(Cell::new(false));
    let flag = toggled.clone();
    let (_view, cx) = cx.add_window_view(|_, cx| {
        let mut rail = FerrisRail::new(env(), data(), cx);
        rail.set_on_toggle(move |_, _| flag.set(true));
        rail
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("ferris-rail-expand").is_none());
    let button = cx
        .debug_bounds("ferris-rail-collapse")
        .expect("collapse button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(
        toggled.get(),
        "the collapse button invokes the shell's on_toggle callback"
    );
}

#[gpui::test]
fn ferris_rail_hides_empty_sections(cx: &mut TestAppContext) {
    let empty = FerrisRailData::default();
    let (view, cx) = cx.add_window_view(|_, cx| FerrisRail::new(env(), empty, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("ferris-rail").is_some());
    assert!(cx.debug_bounds("rail-drafts").is_none());
    assert!(cx.debug_bounds("rail-waiting").is_none());
    assert!(cx.debug_bounds("rail-agenda").is_none());
    // No learned-style claim without an account.
    assert!(cx.debug_bounds("rail-tasks").is_some());
    assert!(cx.debug_bounds("rail-voice-footer").is_none());
    view.read_with(cx, |_, _| {});
}

#[gpui::test]
fn ferris_rail_renders_across_themes_and_modes(cx: &mut TestAppContext) {
    for theme in Theme::ALL {
        for mode in [Mode::Light, Mode::Dark] {
            let env = ReaderEnv::new(theme, mode, Language::De);
            let (view, cx) = cx.add_window_view(|_, cx| FerrisRail::new(env, data(), cx));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("ferris-rail").is_some(),
                "{theme:?} {mode:?}"
            );
            assert!(cx.debug_bounds("rail-drafts").is_some());
            view.read_with(cx, |_, _| {});
        }
    }
}
