use std::cell::RefCell;

use ferripost_test_harness::TestDb;

use super::super::proposal_actions::{TimeProposal, propose_time};
use super::super::{
    CalendarPart, CounterStatus, InvitationChangeField, InvitationState, InvitationView, ItipMail,
    invitations_of_message, list_declined, my_addresses, my_partstat_in, open_proposals,
    remove_cancelled_event, respond_to_invitation, store_invitations,
};
use super::*;

/// Monday 5 January 2026, 08:00 UTC: an hour before the meeting.
const NOW: i64 = 1_767_600_000_000;
const HOUR: i64 = 3_600_000;

#[derive(Default)]
struct Outbox(RefCell<Vec<ItipMail>>);

impl ItipOutbox for Outbox {
    fn queue(&self, _tx: &Connection, mail: &ItipMail) -> Result<i64, AppError> {
        self.0.borrow_mut().push(mail.clone());
        Ok(self.0.borrow().len() as i64)
    }
}

struct World {
    db: TestDb,
    outbox: Outbox,
    calendar: i64,
    mails: i64,
}

fn world() -> World {
    let db = TestDb::open_in_memory().expect("db");
    let account = db.seed_account("me").expect("account");
    db.seed_folder(account, "INBOX").expect("folder");
    db.seed_checked_mail(account).expect("checked mail");
    let account = account.0.get();
    db.conn
        .execute_batch(&format!(
            "INSERT INTO settings (key, value) VALUES ('ui.language', 'en')
               ON CONFLICT(key) DO UPDATE SET value = 'en';
             INSERT INTO cal_accounts (id, name, server_url, home_url, username, user_addresses,
               auto_schedule, mail_account_id, created_at)
             VALUES (1, 'Work', 'https://cal.example.org', 'https://cal.example.org/h/', 'me', '[]',
               0, {account}, 0);
             INSERT INTO calendars (id, account_id, url, display_name, components, visible)
             VALUES (7, 1, 'https://cal.example.org/h/main/', 'Main', 'VEVENT', 1);"
        ))
        .expect("calendar");
    World {
        db,
        outbox: Outbox::default(),
        calendar: 7,
        mails: 0,
    }
}

/// An invitation from boss@example.org on 5 January at `hour` UTC.
fn invite(method: &str, sequence: u32, hour: u8, extra: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nMETHOD:{method}\r\n\
         BEGIN:VEVENT\r\nUID:meet@example.org\r\nSEQUENCE:{sequence}\r\n\
         DTSTAMP:20260101T0{sequence}0000Z\r\nDTSTART:20260105T{hour:02}0000Z\r\n\
         DTEND:20260105T{:02}0000Z\r\nSUMMARY:Planning\r\n{extra}\
         ORGANIZER;CN=The Boss:mailto:boss@example.org\r\n\
         ATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@example.invalid\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
        hour + 1
    )
}

const DAILY: &str = "RRULE:FREQ=DAILY;COUNT=5\r\n";

impl World {
    /// A mail with a calendar part arrives; returns the id of the mail.
    fn receive(&mut self, from: &str, ics: &str, verified: bool) -> i64 {
        self.mails += 1;
        let id: i64 = self
            .db
            .conn
            .query_row(
                "INSERT INTO messages (account_id, folder_id, uid, thread_key, from_addr, date)
                 SELECT f.account_id, f.id, ?1, 't' || ?1, ?2, ?1 FROM folders f LIMIT 1
                 RETURNING id",
                params![self.mails, from],
                |row| row.get(0),
            )
            .expect("mail");
        if verified {
            self.db.mark_sender_checked(id).expect("headers");
        }
        let part = CalendarPart {
            method: None,
            content: ics,
        };
        store_invitations(&self.db.conn, id, &[part], verified, NOW).expect("store");
        id
    }

    fn card(&self, mail: i64) -> InvitationView {
        invitations_of_message(&self.db.conn, mail, NOW)
            .expect("cards")
            .pop()
            .expect("one card")
    }

    fn answer(&self, mail: i64, answer: &Answer) {
        let id = self.card(mail).id;
        let due = hold_answer(&self.db.conn, id, answer, NOW).expect("hold");
        assert_eq!(due, NOW + UNDO_WINDOW_MS);
        assert_eq!(next_due(&self.db.conn).expect("due"), Some(due));
        let done = commit_due(&self.db.conn, &self.outbox, due).expect("commit");
        assert_eq!(done, 1);
        assert_eq!(self.card(mail).answer_error, None);
    }

    fn stored_ics(&self) -> Option<String> {
        find_event_by_uid(&self.db.conn, "meet@example.org")
            .expect("query")
            .map(|event| event.ics)
    }

    fn my_answer(&self, recurrence_id: Option<&str>) -> Option<String> {
        let mine = my_addresses(&self.db.conn).expect("mine");
        my_partstat_in(&self.stored_ics()?, &mine, recurrence_id).0
    }

    fn sent(&self) -> Vec<ItipMail> {
        self.outbox.0.take()
    }
}

fn accept() -> Answer {
    Answer::new(RsvpPartstat::Accepted)
}

fn decline() -> Answer {
    Answer::new(RsvpPartstat::Declined)
}

#[test]
fn accepting_puts_the_event_in_the_calendar_and_tells_the_organizer() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    let card = world.card(mail);
    assert_eq!(card.state, InvitationState::New);
    assert_eq!(card.suggested_calendar_id, Some(world.calendar));
    assert!(card.can_propose && !card.sender_mismatch && card.time_zone_known);
    assert!(card.day.is_some() && card.week.is_none());

    world.answer(
        mail,
        &Answer {
            comment: Some(" See you there ".to_owned()),
            ..accept()
        },
    );
    assert_eq!(world.my_answer(None).as_deref(), Some("ACCEPTED"));
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, ItipMethod::Reply);
    assert_eq!(sent[0].to, ["boss@example.org"]);
    assert!(sent[0].ics.contains("COMMENT:See you there"));
    let card = world.card(mail);
    assert_eq!(card.state, InvitationState::Responded);
    assert_eq!(card.responded_partstat.as_deref(), Some("ACCEPTED"));
    assert!(card.calendar_remembered && card.reply_queued);

    // The same answer again has nothing to tell.
    world.answer(mail, &accept());
    assert!(world.sent().is_empty());
}

#[test]
fn undo_leaves_calendar_and_organizer_alone() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    let id = world.card(mail).id;
    hold_answer(&world.db.conn, id, &accept(), NOW).expect("hold");
    assert!(world.card(mail).pending.is_some());
    assert_eq!(world.stored_ics(), None);
    // Not due yet.
    assert_eq!(
        commit_due(&world.db.conn, &world.outbox, NOW + 1).expect("early"),
        0
    );
    undo_answer(&world.db.conn, id).expect("undo");
    commit_due(&world.db.conn, &world.outbox, NOW + HOUR).expect("late");
    assert!(world.sent().is_empty());
    assert_eq!(world.stored_ics(), None);
    assert_eq!(world.card(mail).state, InvitationState::New);
}

#[test]
fn a_failed_answer_changes_nothing_and_says_why() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    world
        .db
        .conn
        .execute("UPDATE calendars SET read_only = 1", [])
        .expect("read-only");
    let id = world.card(mail).id;
    hold_answer(&world.db.conn, id, &accept(), NOW).expect("hold");
    commit_answer(&world.db.conn, &world.outbox, id, NOW).expect("commit");
    let card = world.card(mail);
    assert_eq!(
        card.answer_error.as_deref(),
        Some("No calendar you can write to")
    );
    assert_eq!(card.state, InvitationState::New);
    assert!(card.pending.is_none() && world.sent().is_empty());
}

#[test]
fn declining_moves_the_event_to_the_declined_list_and_restore_brings_it_back() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    world.answer(mail, &accept());
    world.answer(mail, &decline());
    assert_eq!(world.stored_ics(), None);
    assert_eq!(world.sent().len(), 2);
    let declined = list_declined(&world.db.conn, NOW).expect("list");
    assert_eq!(declined.len(), 1);
    assert_eq!(world.card(mail).declined_id, Some(declined[0].id));

    let restore = Restore {
        partstat: Some(RsvpPartstat::Tentative),
        calendar_id: None,
    };
    let due = hold_restore(&world.db.conn, declined[0].id, restore, NOW).expect("hold");
    let held = list_declined(&world.db.conn, NOW).expect("list");
    assert_eq!(held_restore(&held[0]), Some((restore, due)));
    commit_due(&world.db.conn, &world.outbox, due).expect("commit");
    assert_eq!(world.my_answer(None).as_deref(), Some("TENTATIVE"));
    assert_eq!(world.sent().len(), 1);
    assert!(list_declined(&world.db.conn, NOW).expect("list").is_empty());
    assert_eq!(
        world.card(mail).responded_partstat.as_deref(),
        Some("TENTATIVE")
    );
}

#[test]
fn a_silent_answer_sends_nothing() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    world.answer(
        mail,
        &Answer {
            silent: true,
            ..accept()
        },
    );
    assert!(world.sent().is_empty());
    assert!(world.card(mail).responded_silent);
    // Telling the organizer later is a new answer.
    world.answer(mail, &accept());
    assert_eq!(world.sent().len(), 1);
}

#[test]
fn one_meeting_of_a_series_can_be_answered_alone() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, DAILY), false);
    assert!(world.card(mail).next_occurrence.is_none());
    world.answer(mail, &accept());
    world.sent();
    let next = world.card(mail).next_occurrence.expect("next meeting");
    assert_eq!(next.recurrence_id, "20260105T090000Z");
    let one = Answer {
        occurrence: Some("20260106T090000Z".to_owned()),
        ..Answer::new(RsvpPartstat::Tentative)
    };
    world.answer(mail, &one);
    assert_eq!(world.my_answer(None).as_deref(), Some("ACCEPTED"));
    assert_eq!(
        world.my_answer(Some("20260106T090000Z")).as_deref(),
        Some("TENTATIVE")
    );
    let sent = world.sent();
    assert!(sent[0].ics.contains("RECURRENCE-ID") && !sent[0].ics.contains("RRULE"));
    assert_eq!(world.card(mail).occurrence_answers.len(), 1);

    // Declined: that meeting leaves the calendar, the series stays.
    world.answer(
        mail,
        &Answer {
            occurrence: Some("20260107T090000Z".to_owned()),
            ..decline()
        },
    );
    assert!(world.stored_ics().expect("series").contains("EXDATE"));
    assert_eq!(list_declined(&world.db.conn, NOW).expect("list").len(), 1);
}

#[test]
fn a_verified_update_is_applied_and_a_new_time_asks_again() {
    let mut world = world();
    let first = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), true);
    // Not in the calendar yet: nothing is added without the user.
    assert_eq!(world.stored_ics(), None);
    world.answer(first, &accept());

    let place = world.receive(
        "boss@example.org",
        &invite("REQUEST", 1, 9, "LOCATION:Room 5\r\n"),
        true,
    );
    let card = world.card(place);
    assert!(card.auto_applied && !card.needs_new_answer);
    assert_eq!(card.changes, [InvitationChangeField::Location]);
    assert_eq!(card.responded_partstat.as_deref(), Some("ACCEPTED"));
    assert!(world.stored_ics().expect("event").contains("Room 5"));
    let old = world.card(first);
    assert!(old.outdated);
    assert_eq!(old.newer.map(|newer| newer.message_id), Some(place));

    let moved = world.receive("boss@example.org", &invite("REQUEST", 2, 14, ""), true);
    let card = world.card(moved);
    assert!(card.auto_applied && card.needs_new_answer);
    assert_eq!(world.my_answer(None).as_deref(), Some("NEEDS-ACTION"));
}

#[test]
fn updates_from_anyone_else_wait_for_the_user() {
    for (from, verified) in [("boss@example.org", false), ("mallory@example.org", true)] {
        let mut world = world();
        let first = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), true);
        world.answer(first, &accept());
        let before = world.stored_ics();
        let update = world.receive(from, &invite("REQUEST", 1, 14, ""), verified);
        assert_eq!(world.stored_ics(), before);
        assert!(!world.card(update).auto_applied);
        assert_eq!(
            world.card(update).sender_mismatch,
            from != "boss@example.org"
        );
    }
}

#[test]
fn a_proposal_answers_first_and_then_asks_for_the_new_time() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    let proposal = TimeProposal {
        start_utc: NOW + 6 * HOUR,
        end_utc: NOW + 7 * HOUR,
        answer: Answer {
            comment: Some("Later?".to_owned()),
            ..Answer::new(RsvpPartstat::Tentative)
        },
    };
    let id = world.card(mail).id;
    propose_time(&world.db.conn, &world.outbox, id, &proposal, NOW).expect("propose");
    let methods: Vec<ItipMethod> = world.sent().iter().map(|mail| mail.method).collect();
    assert_eq!(methods, [ItipMethod::Reply, ItipMethod::Counter]);
    let sent = world.card(mail).my_proposal.expect("open proposal");
    assert_eq!(sent.start_utc, proposal.start_utc);
    assert_eq!(world.my_answer(None).as_deref(), Some("TENTATIVE"));

    // Anyone can write this address into a mail, so it closes nothing.
    let decline = invite("DECLINECOUNTER", 0, 9, "");
    let forged = world.receive("boss@example.org", &decline, false);
    assert!(!world.card(forged).kept.expect("kept").trusted);
    assert!(world.card(mail).my_proposal.is_some());

    // The organizer keeps the time: the proposal is no longer open.
    let kept = world.receive("boss@example.org", &decline, true);
    assert_eq!(
        world.card(kept).kept.and_then(|kept| kept.invitation_id),
        Some(id)
    );
    assert!(world.card(mail).my_proposal.is_none());

    let backwards = TimeProposal {
        end_utc: NOW,
        ..proposal
    };
    assert!(propose_time(&world.db.conn, &world.outbox, id, &backwards, NOW).is_err());
}

/// The user organizes the meeting and a guest proposes 14:00.
fn organizer_world() -> (World, i64) {
    let mut world = world();
    let own = invite("REQUEST", 0, 9, "")
        .replace("METHOD:REQUEST\r\n", "")
        .replace("boss@example.org", "swap")
        .replace("me@example.invalid", "guest@example.org")
        .replace("swap", "me@example.invalid");
    crate::calendar::repo::upsert_object(
        &world.db.conn,
        &crate::calendar::repo::UpsertObjectInput {
            calendar_id: world.calendar,
            href: "meet.ics",
            etag: Some("1"),
            ics: &own,
            pending_op: None,
        },
    )
    .expect("event");
    let counter = own
        .replace("VERSION:2.0", "VERSION:2.0\r\nMETHOD:COUNTER")
        .replace("T09", "T14")
        .replace("T10", "T15");
    let mail = world.receive("guest@example.org", &counter, true);
    (world, mail)
}

#[test]
fn a_forged_proposal_can_neither_be_accepted_nor_hide_the_real_one() {
    let (mut world, real) = organizer_world();
    let event = find_event_by_uid(&world.db.conn, "meet@example.org")
        .expect("query")
        .expect("event");
    let ics: String = world
        .db
        .conn
        .query_row("SELECT ics FROM invitations", [], |row| row.get(0))
        .expect("proposal");
    let forged = ics.replace("T14", "T18").replace("T15", "T19");
    let forged = world.receive("guest@example.org", &forged, false);
    let mine = my_addresses(&world.db.conn).expect("mine");
    let open = open_proposals(&world.db.conn, &event, &mine).expect("proposals");
    let mails: Vec<i64> = open.iter().map(|proposal| proposal.message_id).collect();
    assert_eq!(mails, [real]);

    let card = world.card(forged);
    assert_eq!(
        card.counter.map(|counter| counter.status),
        Some(CounterStatus::Unverified)
    );
    for answer in [accept(), decline()] {
        let done = respond_to_invitation(&world.db.conn, &world.outbox, card.id, &answer, NOW);
        assert!(done.is_err());
    }
    assert_eq!(world.stored_ics(), Some(event.ics));
    assert!(world.sent().is_empty());
}

#[test]
fn accepting_a_proposal_moves_the_event() {
    let (world, mail) = organizer_world();
    let counter = world.card(mail).counter.expect("proposal");
    assert_eq!(counter.status, CounterStatus::Open);
    world.answer(mail, &accept());
    let ics = world.stored_ics().expect("event");
    assert!(ics.contains("20260105T140000Z"), "{ics}");
    assert_eq!(
        world.card(mail).counter.map(|counter| counter.status),
        Some(CounterStatus::Accepted)
    );
}

#[test]
fn keeping_the_time_tells_only_the_guest() {
    let (world, mail) = organizer_world();
    let before = world.stored_ics();
    world.answer(mail, &decline());
    assert_eq!(world.stored_ics(), before);
    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, ItipMethod::DeclineCounter);
    assert_eq!(sent[0].to, ["guest@example.org"]);
    assert_eq!(world.card(mail).state, InvitationState::CounterKept);
}

#[test]
fn a_cancellation_removes_the_event_only_for_its_organizer() {
    let mut world = world();
    let mail = world.receive("boss@example.org", &invite("REQUEST", 0, 9, ""), false);
    world.answer(mail, &accept());
    let forged = invite("CANCEL", 1, 9, "").replace("boss@", "mallory@");
    let forged = world.receive("mallory@example.org", &forged, true);
    // Not even when the user accepts an unverified sender.
    let id = world.card(forged).id;
    assert!(remove_cancelled_event(&world.db.conn, id, true, NOW).is_err());
    assert!(world.stored_ics().is_some());

    let unproven = world.receive("boss@example.org", &invite("CANCEL", 2, 9, ""), false);
    let card = world.card(unproven);
    assert!(card.sender_unverified);
    assert!(remove_cancelled_event(&world.db.conn, card.id, false, NOW).is_err());
    assert!(world.stored_ics().is_some());

    let real = world.receive("boss@example.org", &invite("CANCEL", 2, 9, ""), true);
    assert!(!world.card(real).sender_unverified);
    remove_cancelled_event(&world.db.conn, world.card(real).id, false, NOW).expect("remove");
    assert!(world.stored_ics().is_none());
    assert_eq!(world.card(real).state, InvitationState::Removed);
}
