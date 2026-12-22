use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::{Mode, Theme};
use chrono::{Local, NaiveDate, TimeZone};
use ferripost_core::{Language, MeetingRoom};
use ferripost_dav::itip::{
    self, DeliveryChannel, DeliveryState, EventInvitationLink, EventSchedulingInfo, GuestDelivery,
};
use gpui::{Task, TestAppContext};

use super::*;
use crate::reader::ReaderEnv;

fn test_env() -> ReaderEnv {
    ReaderEnv {
        theme: Theme::Ferripost,
        mode: Mode::Light,
        lang: Language::En,
        now: Local.with_ymd_and_hms(2026, 12, 21, 9, 0, 0).unwrap(),
    }
}

fn base_form() -> EventForm {
    EventForm {
        summary: "Sync".into(),
        location: "Room A".into(),
        description: "Line one\nLine two".into(),
        conference: String::new(),
        all_day: false,
        start_date: NaiveDate::from_ymd_opt(2026, 12, 21).expect("valid start date"),
        end_date: NaiveDate::from_ymd_opt(2026, 12, 21).expect("valid end date"),
        start_time: "10:00".into(),
        end_time: "11:00".into(),
        tzid: Some("UTC".into()),
        calendar_id: Some(1),
        rec: NO_RECURRENCE,
        rec_custom: None,
        alarm: AlarmChoice::Minutes(15),
        transparency: Transparency::Opaque,
    }
}

fn own_scheduling_info() -> EventSchedulingInfo {
    EventSchedulingInfo {
        account_id: 1,
        server_sends: false,
        server_host: None,
        own_address: Some("me@example.invalid".into()),
        my_addresses: ["me@example.invalid".to_owned()].into(),
        organizer_is_me: true,
        send_waiting: false,
        delivery: Vec::new(),
        answers: Vec::new(),
        proposals: Vec::new(),
        invitation: None,
    }
}

fn base_calendars() -> Vec<CalendarSummary> {
    vec![CalendarSummary {
        id: 1,
        account_id: 1,
        display_name: "Work".into(),
        color: Some("#2c7be5".into()),
        visible: true,
        read_only: false,
        components: vec!["VEVENT".into()],
        order: 0,
        organizer: Some("me@example.invalid".into()),
    }]
}

#[gpui::test]
fn video_call_field_menu_jitsi_and_validation(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            test_env(),
            base_form(),
            base_calendars(),
            Vec::new(),
            None,
            false,
            false,
            true,
            cx,
        )
    });
    view.update(cx, |ed, cx| {
        ed.set_invite_settings(
            InviteSettings {
                guest_updates: "ask".into(),
                jitsi_server: Some("https://meet.example.invalid".into()),
                rooms: vec![MeetingRoom {
                    name: "Studio".into(),
                    url: "https://zoom.us/j/123456".into(),
                }],
                require_encryption: false,
            },
            cx,
        );
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("video-call-empty").is_some());

    // Open menu -> personal room + Jitsi options appear.
    let trigger = cx.debug_bounds("vc-add-trigger").expect("trigger");
    cx.simulate_mouse_move(trigger.center(), None, gpui::Modifiers::default());
    cx.simulate_click(trigger.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("video-call-menu").is_some());
    assert!(cx.debug_bounds("vc-room-0").is_some());
    assert!(cx.debug_bounds("vc-menu-jitsi").is_some());

    // Pick Jitsi -> valid https conference URL set & card shown.
    view.update(cx, |ed, cx| ed.insert_jitsi_video_call(cx));
    cx.run_until_parked();
    let conf = view.read_with(cx, |ed, _| ed.form().conference.clone());
    assert!(conf.starts_with("https://meet.example.invalid/"));
    assert!(cx.debug_bounds("video-call-set").is_some());
    assert!(cx.debug_bounds("vc-copy").is_some());
    assert!(cx.debug_bounds("vc-change").is_some());
    assert!(cx.debug_bounds("vc-remove").is_some());

    // Clear link -> back to empty.
    view.update(cx, |ed, cx| ed.clear_video_call(cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |ed, _| ed.form().conference.is_empty()));
}

#[gpui::test]
fn organizer_tools_send_preview_role_toggle_tally_and_prompts(cx: &mut TestAppContext) {
    let saved_notify: Rc<Cell<Option<bool>>> = Rc::new(Cell::new(None));
    let saved_clone = saved_notify.clone();

    let guests = vec![
        CalendarAttendee {
            email: "alice@example.invalid".into(),
            name: Some("Alice".into()),
            role: "REQ-PARTICIPANT".into(),
            partstat: "ACCEPTED".into(),
            rsvp: true,
        },
        CalendarAttendee {
            email: "bob@example.invalid".into(),
            name: Some("Bob".into()),
            role: "REQ-PARTICIPANT".into(),
            partstat: "NEEDS-ACTION".into(),
            rsvp: true,
        },
    ];
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            test_env(),
            base_form(),
            base_calendars(),
            guests,
            Some(1),
            false,
            false,
            true,
            cx,
        )
        .on_save_request(move |req, _, _| {
            saved_clone.set(req.notify_attendees);
        })
        .on_remind_guests(|_, _, _, _| {})
        .on_publish_event(|_, _, _, _| {})
    });

    view.update(cx, |ed, cx| {
        ed.set_scheduling_info(
            Some(EventSchedulingInfo {
                delivery: vec![GuestDelivery {
                    uid: "u1".into(),
                    recipient: "bob@example.invalid".into(),
                    method: "REQUEST".into(),
                    channel: DeliveryChannel::Mail,
                    state: DeliveryState::Sent,
                    code: Some("250".into()),
                    detail: None,
                    outbox_id: Some(1),
                    updated_at: 1000,
                    reminded_at: None,
                }],
                ..own_scheduling_info()
            }),
            cx,
        );
        ed.set_contact_suggestions(
            vec![ContactSuggestion {
                email: "carol@example.invalid".into(),
                name: Some("Carol".into()),
            }],
            cx,
        );
        ed.set_busy_loader(Rc::new(|_, _| Task::ready(Ok(BusyTimes::default()))), cx);
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("guest-tally").is_some());
    assert!(cx.debug_bounds("editor-remind-all").is_some());
    assert!(cx.debug_bounds("attendee-autocomplete").is_some());
    assert!(cx.debug_bounds("availability-strip").is_some());
    assert!(cx.debug_bounds("editor-publish").is_some());

    // Toggle role REQ -> OPT.
    view.update(cx, |ed, cx| {
        ed.set_guest_role("bob@example.invalid", "OPT-PARTICIPANT", cx)
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |ed, _| ed.attendees()[1].role.clone()),
        "OPT-PARTICIPANT"
    );

    // Edit title -> guest_updates="ask" triggers SendUpdatePrompt on Save.
    view.update_in(cx, |ed, window, cx| {
        let mut f = ed.form().clone();
        f.summary = "Renamed Sync".into();
        ed.set_form(f, cx);
        ed.handle_save_clicked(window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("editor-ask-prompt").is_some());

    // Choose Save without notifying.
    view.update_in(cx, |ed, window, cx| {
        ed.submit_save(None, Some(false), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(saved_notify.get(), Some(false));
}

#[gpui::test]
fn inline_rsvp_shows_for_foreign_invitation_event(cx: &mut TestAppContext) {
    let clicked: Rc<Cell<Option<RsvpPartstat>>> = Rc::new(Cell::new(None));
    let clicked_c = clicked.clone();
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            test_env(),
            base_form(),
            base_calendars(),
            Vec::new(),
            Some(1),
            true,
            false,
            false,
            cx,
        )
        .on_rsvp(move |_, ps, _, _| clicked_c.set(Some(ps)))
    });
    view.update(cx, |ed, cx| {
        ed.set_scheduling_info(
            Some(EventSchedulingInfo {
                account_id: 1,
                server_sends: false,
                server_host: None,
                own_address: Some("me@example.invalid".into()),
                my_addresses: ["me@example.invalid".to_owned()].into(),
                organizer_is_me: false,
                send_waiting: false,
                delivery: Vec::new(),
                answers: Vec::new(),
                proposals: Vec::new(),
                invitation: Some(EventInvitationLink {
                    invitation_id: 9,
                    partstat: Some("TENTATIVE".into()),
                }),
            }),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("editor-inline-rsvp").is_some());
    let yes = cx.debug_bounds("editor-rsvp-yes").expect("yes");
    cx.simulate_click(yes.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(clicked.get(), Some(RsvpPartstat::Accepted));
}

#[gpui::test]
fn the_strip_asks_again_for_new_guests_and_finds_a_time_for_all(cx: &mut TestAppContext) {
    let guest = |email: &str| CalendarAttendee::new(email.to_owned(), None);
    let guests = vec![guest("Me@example.invalid"), guest("Alice@example.invalid")];
    let mut form = base_form();
    form.start_time = "09:00".into();
    form.end_time = "09:30".into();
    let (view, cx) = cx.add_window_view(|_, cx| {
        EventEditor::new(
            test_env(),
            form,
            base_calendars(),
            guests,
            None,
            false,
            false,
            true,
            cx,
        )
    });
    let asked: Rc<RefCell<Vec<BusyQuery>>> = Rc::default();
    let log = asked.clone();
    view.update(cx, |editor, cx| {
        editor.set_scheduling_info(Some(own_scheduling_info()), cx);
        editor.set_busy_loader(
            Rc::new(move |query, _| {
                log.borrow_mut().push(query.clone());
                // Alice is never free in the first two days; nobody knows about Bob.
                let alice = itip::BusyInterval {
                    start_utc: query.start_utc,
                    end_utc: query.start_utc + 48 * 3_600_000,
                    busy_type: itip::BusyType::Busy,
                };
                Task::ready(Ok(BusyTimes {
                    own: Vec::new(),
                    guests: [("alice@example.invalid".to_owned(), vec![alice])].into(),
                }))
            }),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(asked.borrow().len(), 1);
    assert_eq!(asked.borrow()[0].guests, ["alice@example.invalid"]);
    assert!(cx.debug_bounds("fb-alice@example.invalid").is_some());
    assert!(cx.debug_bounds("fb-me@example.invalid").is_none());

    view.update(cx, |editor, cx| {
        editor.attendees.push(guest("bob@example.invalid"));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(asked.borrow().len(), 2);

    let button = cx.debug_bounds("fb-next-slot").expect("button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let form = view.read_with(cx, |editor, _| editor.form().clone());
    let today = chrono::Local::now().date_naive();
    assert!(form.start_date >= today + chrono::Duration::days(2));
    assert_eq!(
        (form.start_time.as_str(), form.end_time.as_str()),
        ("08:00", "08:30")
    );
    // Bob could not be considered.
    assert!(cx.debug_bounds("fb-note").is_some());
}
