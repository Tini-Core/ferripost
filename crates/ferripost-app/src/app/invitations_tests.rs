//! Invitations and event suggestions from the reader to calendar and outbox.

use chrono::{Local, TimeDelta};
use ferripost_dav::itip::{self, Answer, CalendarPart};
use gpui::{Entity, TestAppContext, VisualTestContext};

use super::wiring_tests::{seed_calendar, seed_mail, test_services, test_shell};
use crate::calendar_ui::invitation::{InvitationEvent, SuggestionAction};
use crate::calendar_ui::{DeclinedAction, EditorTarget, RsvpPartstat, SaveEventRequest};
use crate::chrome::toast::ToastCommand;
use crate::shell::{Shell, ShellView};

fn ics() -> String {
    let start = Local::now().to_utc() + TimeDelta::days(2);
    let end = start + TimeDelta::hours(1);
    let stamp = "%Y%m%dT%H%M%SZ";
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n\
         UID:plan@example.invalid\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:{}\r\nDTEND:{}\r\n\
         SUMMARY:Planning\r\nORGANIZER;CN=Ferris:mailto:ferris@example.invalid\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:synthetic@example.invalid\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
        start.format(stamp),
        end.format(stamp)
    )
}

/// A shell that shows a mail with an invitation. Returns the invitation.
fn with_invitation(
    cx: &mut TestAppContext,
    test: impl FnOnce(i64, Entity<Shell>, &mut VisualTestContext),
) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_, _, mail) = seed_mail(&db).expect("mail");
    seed_calendar(&db).expect("calendar");
    let invitation = db
        .write_err::<_, itip::SchedulingError>(|tx| {
            let part = CalendarPart {
                method: None,
                content: &ics(),
            };
            itip::store_invitations(tx, mail, &[part], true, 0)?;
            tx.execute(
                "INSERT INTO event_suggestions(id, message_id, account_id, thread_key, title,
                   start_local, end_local, created_at)
                 SELECT 5, id, account_id, thread_key, 'Lunch', '2999-10-06T12:00:00',
                   '2999-10-06T13:00:00', 0 FROM messages WHERE id = ?1",
                [mail],
            )?;
            Ok(tx.query_row("SELECT id FROM invitations", [], |row| row.get(0))?)
        })
        .expect("invitation");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    shell.update(cx, |shell, cx| shell.open_thread("thread-1".to_owned(), cx));
    cx.run_until_parked();
    test(invitation, shell, cx);
}

fn count(shell: &Entity<Shell>, cx: &mut VisualTestContext, sql: &str) -> i64 {
    shell.read_with(cx, |shell, _| {
        shell
            .services
            .db()
            .read(|conn| Ok(conn.query_row(sql, [], |row| row.get(0))?))
            .expect("count")
    })
}

fn send(shell: &Entity<Shell>, cx: &mut VisualTestContext, event: InvitationEvent) {
    shell.update(cx, |shell, cx| shell.on_invitation_event(&event, cx));
    cx.run_until_parked();
}

fn accept(invitation: i64) -> InvitationEvent {
    InvitationEvent::Answer {
        invitation,
        answer: Answer::new(RsvpPartstat::Accepted),
        countdown: "Accepted. {n} s".to_owned(),
    }
}

const EVENTS: &str = "SELECT count(*) FROM cal_objects";
const MAILS: &str = "SELECT count(*) FROM outbox";

#[gpui::test]
fn an_answer_can_be_taken_back(cx: &mut TestAppContext) {
    with_invitation(cx, |invitation, shell, cx| {
        let button = cx.debug_bounds("inv-accept").expect("Accept");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            let toast = shell.toasts.current.as_ref().expect("toast");
            let action = toast.action.as_ref().expect("undo");
            assert_eq!(action.command, ToastCommand::UndoAnswer(invitation));
        });
        assert!(cx.debug_bounds("inv-undo").is_some());
        send(&shell, cx, InvitationEvent::Undo(invitation));
        shell.read_with(cx, |shell, _| {
            let toast = shell.toasts.current.as_ref();
            assert_eq!(toast, None);
        });
        assert_eq!(count(&shell, cx, EVENTS) + count(&shell, cx, MAILS), 0);
        assert_eq!(
            count(
                &shell,
                cx,
                "SELECT count(pending_until) FROM cal_invite_state"
            ),
            0
        );
    });
}

#[gpui::test]
fn an_answer_reaches_calendar_and_organizer(cx: &mut TestAppContext) {
    with_invitation(cx, |invitation, shell, cx| {
        send(&shell, cx, accept(invitation));
        assert_eq!(count(&shell, cx, EVENTS) + count(&shell, cx, MAILS), 0);
        send(&shell, cx, InvitationEvent::SendNow(invitation));
        assert_eq!(count(&shell, cx, EVENTS), 1);
        assert_eq!(count(&shell, cx, MAILS), 1);
        // "Open in calendar" leads to the event.
        let object_id = count(&shell, cx, "SELECT id FROM cal_objects");
        let open = InvitationEvent::OpenEvent {
            object_id,
            recurrence_id: None,
        };
        send(&shell, cx, open);
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.view(cx), ShellView::Calendar);
            assert!(matches!(
                shell.calendar_state.editor_state,
                Some(EditorTarget::Existing { object_id: open, .. }) if open == object_id
            ));
        });
    });
}

#[gpui::test]
fn held_answers_go_out_after_a_restart(cx: &mut TestAppContext) {
    with_invitation(cx, |invitation, shell, cx| {
        shell.update(cx, |shell, _| {
            let answer = Answer::new(RsvpPartstat::Tentative);
            shell
                .services
                .db()
                .write_err(|tx| itip::hold_answer(tx, invitation, &answer, 0))
                .expect("held long ago");
        });
        shell.update(cx, |shell, cx| shell.watch_held_answers(cx));
        cx.run_until_parked();
        assert_eq!(count(&shell, cx, EVENTS), 1);
        assert_eq!(count(&shell, cx, MAILS), 1);
    });
}

#[gpui::test]
fn a_declined_event_can_be_restored(cx: &mut TestAppContext) {
    with_invitation(cx, |invitation, shell, cx| {
        let answer = InvitationEvent::Retry(invitation, RsvpPartstat::Declined);
        send(&shell, cx, answer);
        let declined = count(&shell, cx, "SELECT id FROM cal_declined");
        assert_eq!(count(&shell, cx, EVENTS), 0);
        for action in [
            DeclinedAction::Restore(Some(RsvpPartstat::Accepted)),
            DeclinedAction::RestoreNow,
        ] {
            shell.update(cx, |shell, cx| shell.declined_action(declined, action, cx));
            cx.run_until_parked();
        }
        assert_eq!(count(&shell, cx, EVENTS), 1);
        assert_eq!(count(&shell, cx, "SELECT count(*) FROM cal_declined"), 0);
        assert_eq!(count(&shell, cx, MAILS), 2);
    });
}

const OPEN: &str = "SELECT count(*) FROM event_suggestions WHERE state = 'new'";

#[gpui::test]
fn an_edited_suggestion_is_done_once_it_is_saved(cx: &mut TestAppContext) {
    with_invitation(cx, |_, shell, cx| {
        assert!(cx.debug_bounds("event-suggestion-card").is_some());
        shell.update(cx, |shell, cx| {
            shell.on_suggestion_action(5, SuggestionAction::Edit, cx);
        });
        cx.run_until_parked();
        assert_eq!(count(&shell, cx, OPEN), 1);
        let form = shell.read_with(cx, |shell, cx| {
            let editor = shell.calendar_sheet.read(cx).editor().expect("editor");
            editor.read(cx).form().clone()
        });
        assert_eq!(
            (form.summary.as_str(), form.start_time.as_str()),
            ("Lunch", "12:00")
        );
        shell.update(cx, |shell, cx| {
            shell.save_calendar_event_request(&SaveEventRequest::new(form), None, cx);
        });
        assert_eq!(count(&shell, cx, OPEN), 0);
        assert_eq!(count(&shell, cx, EVENTS), 1);
    });
}

#[gpui::test]
fn a_suggestion_is_added_or_dismissed(cx: &mut TestAppContext) {
    for (action, events) in [(SuggestionAction::Add, 1), (SuggestionAction::Dismiss, 0)] {
        with_invitation(cx, |_, shell, cx| {
            shell.update(cx, |shell, cx| shell.on_suggestion_action(5, action, cx));
            cx.run_until_parked();
            assert_eq!(count(&shell, cx, OPEN), 0);
            assert_eq!(count(&shell, cx, EVENTS), events);
        });
    }
}
