use std::cell::Cell;
use std::rc::Rc;

use crate::{Mode, Theme};
use chrono::{Local, NaiveDate, TimeZone};
use ferripost_core::{Language, MeetingRoom};
use ferripost_dav::itip::{
    DeliveryChannel, DeliveryState, EventInvitationLink, EventSchedulingInfo, GuestDelivery,
};
use gpui::TestAppContext;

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
        guests: String::new(),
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
        .on_remind_attendee(|_, _, _| {})
        .on_publish_event(|_, _, _, _| {})
    });

    view.update(cx, |ed, cx| {
        ed.set_scheduling_info(
            Some(EventSchedulingInfo {
                account_id: 1,
                auto_schedule: false,
                server_sends: false,
                server_host: None,
                own_address: Some("me@example.invalid".into()),
                my_addresses: vec!["me@example.invalid".into()],
                organizer_is_me: true,
                send_waiting: false,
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
                answers: Vec::new(),
                proposals: Vec::new(),
                invitation: None,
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
        ed.set_availability(
            vec![PersonAvailability {
                email: "me@example.invalid".into(),
                label: "me".into(),
                is_self: true,
                status: AvailabilityStatus::Ok,
                busy: Vec::new(),
            }],
            cx,
        );
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("guest-tally").is_some());
    assert!(cx.debug_bounds("editor-remind-all").is_some());
    assert!(cx.debug_bounds("attendee-autocomplete").is_some());
    assert!(cx.debug_bounds("availability-strip").is_some());
    assert!(cx.debug_bounds("editor-publish").is_some());

    // Toggle role REQ -> OPT.
    view.update(cx, |ed, cx| {
        ed.toggle_attendee_role("bob@example.invalid", cx)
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
                auto_schedule: false,
                server_sends: false,
                server_host: None,
                own_address: Some("me@example.invalid".into()),
                my_addresses: vec!["me@example.invalid".into()],
                organizer_is_me: false,
                send_waiting: false,
                delivery: Vec::new(),
                answers: Vec::new(),
                proposals: Vec::new(),
                invitation: Some(EventInvitationLink {
                    invitation_id: 9,
                    partstat: Some("TENTATIVE".into()),
                    organizer: Some("boss@example.invalid".into()),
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
fn invitation_card_cancel_reply_join_newer_and_retry(cx: &mut TestAppContext) {
    // 1. CANCEL card with local event -> Remove from calendar button.
    let removed = Rc::new(Cell::new(false));
    let rem_c = removed.clone();
    let cancel_inv = InvitationView {
        id: 7,
        message_id: 1,
        uid: "u-cancel".into(),
        method: InvitationMethod::Cancel,
        summary: Some("Cancelled Standup".into()),
        organizer_email: Some("boss@example.invalid".into()),
        organizer_name: Some("Boss".into()),
        start_utc: Some(1_797_847_200_000),
        end_utc: Some(1_797_850_800_000),
        conference: Some(InvitationConference {
            url: "https://meet.jit.si/ferripost-room".into(),
            provider: Some("Jitsi".into()),
            from_text: false,
        }),
        state: InvitationState::New,
        local_event: Some(LocalEventRef {
            object_id: 42,
            calendar_id: 1,
            calendar_name: "Work".into(),
            my_partstat: None,
            recurrence_id: None,
        }),
        time_zone_known: true,
        ..Default::default()
    };
    let (_v, cx_cancel) = cx.add_window_view(|_, cx| {
        InvitationCard::new(test_env(), cancel_inv, cx)
            .on_remove_cancelled(move |_, _, _| rem_c.set(true))
    });
    cx_cancel.run_until_parked();
    assert!(cx_cancel.debug_bounds("inv-join").is_some());
    let btn = cx_cancel
        .debug_bounds("inv-cancel-remove")
        .expect("cancel remove");
    cx_cancel.simulate_click(btn.center(), gpui::Modifiers::default());
    cx_cancel.run_until_parked();
    assert!(removed.get());

    // 2. Outdated REQUEST with Newer link + reply_error retry.
    let newer_opened = Rc::new(Cell::new(false));
    let n_c = newer_opened.clone();
    let retried = Rc::new(Cell::new(false));
    let r_c = retried.clone();
    let req_inv = InvitationView {
        id: 8,
        message_id: 2,
        uid: "u-req".into(),
        method: InvitationMethod::Request,
        summary: Some("Planning".into()),
        organizer_email: Some("org@example.invalid".into()),
        organizer_name: Some("Org".into()),
        start_utc: Some(1_797_847_200_000),
        end_utc: Some(1_797_850_800_000),
        state: InvitationState::Responded,
        my_partstat: Some("ACCEPTED".into()),
        responded_partstat: Some("ACCEPTED".into()),
        time_zone_known: true,
        outdated: true,
        newer: Some(NewerInvite {
            message_id: 3,
            received_at: Some(1_797_847_000_000),
            thread_key: "thread-newer".into(),
        }),
        reply_error: Some(ReplyError {
            rejected: true,
            code: Some("550".into()),
            reason: Some("Mailbox unavailable".into()),
        }),
        ..Default::default()
    };
    let (_v2, cx_req) = cx.add_window_view(|_, cx| {
        InvitationCard::new(test_env(), req_inv, cx)
            .on_open_newer(move |tk, _, _| {
                if tk == "thread-newer" {
                    n_c.set(true);
                }
            })
            .on_retry_reply(move |_, _, _| r_c.set(true))
    });
    cx_req.run_until_parked();
    let newer_btn = cx_req.debug_bounds("inv-go-newer").expect("go newer");
    cx_req.simulate_click(newer_btn.center(), gpui::Modifiers::default());
    let retry_btn = cx_req.debug_bounds("inv-retry-reply").expect("retry");
    cx_req.simulate_click(retry_btn.center(), gpui::Modifiers::default());
    cx_req.run_until_parked();
    assert!(newer_opened.get());
    assert!(retried.get());

    // 3. REPLY card renders status + open-in-calendar link.
    let reply_inv = InvitationView {
        id: 9,
        message_id: 4,
        uid: "u-reply".into(),
        method: InvitationMethod::Reply,
        summary: Some("Planning".into()),
        state: InvitationState::ReplyApplied,
        reply: Some(ReplyInfo {
            email: "alice@example.invalid".into(),
            name: Some("Alice".into()),
            partstat: "ACCEPTED".into(),
        }),
        local_event: Some(LocalEventRef {
            object_id: 55,
            calendar_id: 1,
            calendar_name: "Work".into(),
            my_partstat: None,
            recurrence_id: None,
        }),
        time_zone_known: true,
        ..Default::default()
    };
    let (_v3, cx_reply) = cx.add_window_view(|_, cx| {
        InvitationCard::new(test_env(), reply_inv, cx).on_open_event(|_, _, _| {})
    });
    cx_reply.run_until_parked();
    assert!(cx_reply.debug_bounds("inv-state").is_some());
    assert!(cx_reply.debug_bounds("inv-reply-open").is_some());
}
