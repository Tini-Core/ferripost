use std::cell::RefCell;
use std::rc::Rc;

use chrono::TimeZone as _;
use ferripost_core::Language;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

use super::text::{CardKind, card_kind, given_answer, header_line, held_toast};
use super::*;
use crate::calendar_ui::types::*;
use crate::theme::{Mode, Theme};

type Events = Rc<RefCell<Vec<InvitationEvent>>>;

fn env(lang: Language) -> ReaderEnv {
    ReaderEnv::new(Theme::Ferripost, Mode::Light, lang)
}

fn at(day: u32, hour: u32) -> i64 {
    Local
        .with_ymd_and_hms(2026, 7, day, hour, 0, 0)
        .earliest()
        .expect("time")
        .timestamp_millis()
}

fn invitation() -> InvitationView {
    InvitationView {
        id: 1,
        method: InvitationMethod::Request,
        summary: Some("Project kickoff".to_owned()),
        location: Some("Headquarters".to_owned()),
        organizer_email: Some("jonas@example.invalid".to_owned()),
        organizer_name: Some("Jonas Weber".to_owned()),
        start_utc: Some(at(20, 14)),
        end_utc: Some(at(20, 15)),
        time_zone_known: true,
        suggested_calendar_id: Some(7),
        can_propose: true,
        ..Default::default()
    }
}

fn counter() -> InvitationView {
    InvitationView {
        method: InvitationMethod::Counter,
        counter: Some(CounterProposal {
            status: CounterStatus::Open,
            proposer_email: "anna@example.invalid".to_owned(),
            proposer_name: Some("Anna Berg".to_owned()),
            guest_count: 3,
            ..Default::default()
        }),
        ..invitation()
    }
}

fn show(
    inv: InvitationView,
    cx: &mut TestAppContext,
) -> (Entity<InvitationCard>, Events, &mut VisualTestContext) {
    let (card, cx) = cx.add_window_view(|_, cx| InvitationCard::new(env(Language::En), inv, cx));
    let events = Events::default();
    let seen = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&card, move |_, event: &InvitationEvent, _| {
            seen.borrow_mut().push(event.clone());
        })
        .detach();
    });
    cx.run_until_parked();
    (card, events, cx)
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let button = cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is shown"));
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The selectors of the frame that is drawn now; older ones stay known.
fn shown(name: &'static str, inv: InvitationView, cx: &mut TestAppContext) -> bool {
    let (_, _, cx) = show(inv, cx);
    cx.debug_bounds(name).is_some()
}

#[test]
fn the_kind_says_where_the_invitation_stands() {
    let kind = |change: fn(&mut InvitationView)| {
        let mut inv = invitation();
        change(&mut inv);
        card_kind(&inv)
    };
    assert_eq!(kind(|_| {}), CardKind::Invitation);
    assert_eq!(
        kind(|inv| inv.method = InvitationMethod::Cancel),
        CardKind::Canceled
    );
    assert_eq!(
        kind(|inv| inv.method = InvitationMethod::Reply),
        CardKind::Reply
    );
    assert_eq!(kind(|inv| inv.outdated = true), CardKind::Outdated);
    assert_eq!(
        kind(|inv| inv.changes = vec![InvitationChangeField::Time]),
        CardKind::Update
    );
    assert_eq!(
        kind(|inv| inv.rrule = Some("FREQ=WEEKLY".to_owned())),
        CardKind::Series
    );
    assert_eq!(
        kind(|inv| {
            inv.state = InvitationState::Responded;
            inv.responded_partstat = Some("ACCEPTED".to_owned());
        }),
        CardKind::Accepted
    );
}

#[test]
fn a_moved_event_asks_for_a_new_answer() {
    let mut inv = InvitationView {
        state: InvitationState::Responded,
        responded_partstat: Some("ACCEPTED".to_owned()),
        ..invitation()
    };
    assert_eq!(given_answer(&inv), Some(RsvpPartstat::Accepted));
    inv.needs_new_answer = true;
    assert_eq!(given_answer(&inv), None);
}

#[test]
fn texts_name_the_organizer() {
    let mut inv = invitation();
    for lang in [Language::En, Language::De] {
        let env = env(lang);
        assert!(header_line(&env, &inv).contains("Jonas Weber"));
        let toast = held_toast(&env, &inv, RsvpPartstat::Accepted, false);
        assert!(toast.contains("{n}") && toast.contains("Jonas"), "{toast}");
    }
    inv.organizer_name = None;
    assert!(header_line(&env(Language::En), &inv).contains("jonas@example.invalid"));
}

#[test]
fn seconds_are_rounded_up_and_end_at_zero() {
    assert_eq!(seconds_left(None, 0), 0);
    assert_eq!(seconds_left(Some(5_500), 0), 6);
    assert_eq!(seconds_left(Some(0), 1_000), 0);
}

#[gpui::test]
fn a_click_answers_once_until_the_state_comes_back(cx: &mut TestAppContext) {
    let (card, events, cx) = show(invitation(), cx);
    click("inv-accept", cx);
    click("inv-decline", cx);
    match events.borrow().as_slice() {
        [
            InvitationEvent::Answer {
                invitation: 1,
                answer,
                ..
            },
        ] => {
            assert_eq!(answer.partstat, RsvpPartstat::Accepted);
            assert_eq!(answer.calendar_id, Some(7));
            assert!(!answer.silent);
        }
        other => panic!("one answer, got {other:?}"),
    }
    let held = InvitationView {
        pending: Some(InvitationPending {
            partstat: RsvpPartstat::Accepted,
            sends_at: Local::now().timestamp_millis() + 10_000,
            occurrence: None,
        }),
        ..invitation()
    };
    card.update(cx, |card, cx| card.set_invitation(held, cx));
    cx.run_until_parked();
    click("inv-undo", cx);
    assert!(matches!(
        events.borrow().last(),
        Some(InvitationEvent::Undo(1))
    ));
}

#[gpui::test]
fn the_menu_silences_the_answer(cx: &mut TestAppContext) {
    let (_, events, cx) = show(invitation(), cx);
    click("inv-more", cx);
    click("inv-menu-0", cx);
    click("inv-maybe", cx);
    match events.borrow().last() {
        Some(InvitationEvent::Answer { answer, .. }) => {
            assert!(answer.silent);
            assert_eq!(answer.partstat, RsvpPartstat::Tentative);
        }
        other => panic!("an answer, got {other:?}"),
    }
}

#[gpui::test]
fn another_time_is_proposed_from_the_form(cx: &mut TestAppContext) {
    let (card, events, cx) = show(invitation(), cx);
    card.update(cx, |card, cx| {
        card.open_form(cx);
        cx.notify();
    });
    cx.run_until_parked();
    // The same time as before is no proposal.
    click("inv-propose-send", cx);
    assert!(matches!(
        events.borrow().as_slice(),
        [InvitationEvent::ProposedTime { start_utc, .. }] if *start_utc == at(20, 14)
    ));
    card.update(cx, |card, cx| {
        let form = card.form.as_mut().expect("form");
        form.type_time("16:00", "17:30");
        cx.notify();
    });
    cx.run_until_parked();
    click("inv-propose-send", cx);
    match events.borrow().last() {
        Some(InvitationEvent::Propose { proposal, .. }) => {
            assert_eq!(proposal.start_utc, at(20, 16));
            assert_eq!(proposal.end_utc, at(20, 17) + 1_800_000);
            assert_eq!(proposal.answer.partstat, RsvpPartstat::Tentative);
        }
        other => panic!("a proposal, got {other:?}"),
    }
}

#[gpui::test]
fn a_cancelled_event_can_be_removed(cx: &mut TestAppContext) {
    let cancelled = InvitationView {
        method: InvitationMethod::Cancel,
        local_event: Some(LocalEventRef {
            object_id: 42,
            calendar_id: 7,
            ..Default::default()
        }),
        ..invitation()
    };
    let (_, events, cx) = show(cancelled.clone(), cx);
    click("inv-remove", cx);
    assert!(matches!(
        events.borrow().as_slice(),
        [InvitationEvent::RemoveCancelled {
            invitation: 1,
            accept_unverified: false,
        }]
    ));

    let (_, events, cx) = show(
        InvitationView {
            sender_unverified: true,
            ..cancelled
        },
        cx,
    );
    click("inv-remove", cx);
    assert!(matches!(
        events.borrow().as_slice(),
        [InvitationEvent::RemoveCancelled {
            accept_unverified: true,
            ..
        }]
    ));
}

#[gpui::test]
fn an_unverified_reply_waits_for_a_click(cx: &mut TestAppContext) {
    let reply = |state| InvitationView {
        method: InvitationMethod::Reply,
        state,
        reply: Some(ReplyInfo {
            email: "anna@example.invalid".to_owned(),
            name: None,
            partstat: "ACCEPTED".to_owned(),
        }),
        ..invitation()
    };
    assert!(!shown(
        "inv-apply-reply",
        reply(InvitationState::ReplyApplied),
        cx
    ));
    let (_, events, cx) = show(reply(InvitationState::New), cx);
    click("inv-apply-reply", cx);
    assert!(matches!(
        events.borrow().as_slice(),
        [InvitationEvent::ApplyReply(1)]
    ));
}

#[gpui::test]
fn only_a_known_state_offers_answers(cx: &mut TestAppContext) {
    let outdated = InvitationView {
        outdated: true,
        newer: Some(NewerInvite {
            thread_key: "newer".to_owned(),
            ..Default::default()
        }),
        ..invitation()
    };
    assert!(!shown("inv-accept", outdated.clone(), cx));
    let (_, events, cx) = show(outdated, cx);
    click("inv-newer", cx);
    assert!(matches!(
        events.borrow().as_slice(),
        [InvitationEvent::OpenThread(key)] if key == "newer"
    ));
}

#[gpui::test]
fn keeping_the_time_takes_a_message(cx: &mut TestAppContext) {
    let (card, events, cx) = show(counter(), cx);
    click("proposal-keep", cx);
    card.update(cx, |card, _| card.set_message(" Sorry, no "));
    click("proposal-keep-tell", cx);
    match events.borrow().as_slice() {
        [InvitationEvent::Answer { answer, .. }] => {
            assert_eq!(answer.partstat, RsvpPartstat::Declined);
            assert_eq!(answer.comment.as_deref(), Some("Sorry, no"));
        }
        other => panic!("one answer, got {other:?}"),
    }
}

#[gpui::test]
fn an_untrusted_proposal_has_no_buttons(cx: &mut TestAppContext) {
    let mut inv = counter();
    assert!(shown("proposal-accept", inv.clone(), cx));
    for status in [CounterStatus::Untrusted, CounterStatus::Unverified] {
        if let Some(counter) = &mut inv.counter {
            counter.status = status;
        }
        assert!(!shown("proposal-accept", inv.clone(), cx));
        assert!(!shown("proposal-keep", inv.clone(), cx));
    }
}

#[gpui::test]
fn a_kept_time_is_answered_on_the_invitation(cx: &mut TestAppContext) {
    let (_, events, cx) = show(
        InvitationView {
            method: InvitationMethod::DeclineCounter,
            kept: Some(KeptInvitation {
                trusted: true,
                invitation_id: Some(42),
                ..Default::default()
            }),
            ..invitation()
        },
        cx,
    );
    click("kept-accept", cx);
    assert!(matches!(
        events.borrow().as_slice(),
        [InvitationEvent::Answer { invitation: 42, .. }]
    ));
}

struct Suggested(EventSuggestionView, Rc<RefCell<Vec<SuggestionAction>>>);

impl Render for Suggested {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .child(suggestion_card(&env(Language::En), &self.0, |action| {
                let seen = self.1.clone();
                move |_: &ClickEvent, _: &mut Window, _: &mut gpui::App| {
                    seen.borrow_mut().push(action);
                }
            }))
    }
}

#[gpui::test]
fn a_suggestion_needs_a_calendar_to_be_added(cx: &mut TestAppContext) {
    for calendar_id in [None, Some(7)] {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let suggestion = EventSuggestionView {
            title: "Dentist".to_owned(),
            start_local: "2026-07-20T14:00:00".to_owned(),
            end_local: "2026-07-20T15:00:00".to_owned(),
            calendar_id,
            ..Default::default()
        };
        let (_, cx) = cx.add_window_view(|_, _| Suggested(suggestion, seen.clone()));
        cx.run_until_parked();
        click("suggestion-add", cx);
        click("suggestion-edit", cx);
        click("suggestion-dismiss", cx);
        let added = seen.borrow().contains(&SuggestionAction::Add);
        assert_eq!(added, calendar_id.is_some());
        assert!(
            seen.borrow()
                .ends_with(&[SuggestionAction::Edit, SuggestionAction::Dismiss])
        );
    }
}
