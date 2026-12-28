//! Carries out what the user does on invitation cards and event suggestions
//! in the reader, and on the list of declined events.
//!
//! An answer waits ten seconds in the database before it reaches the calendar
//! and the organizer. One timer watches for the next one that is due; at the
//! start of the app it also finds answers that were waiting when it closed.

use std::time::Duration;

use chrono::Local;
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, AppEvent};
use ferripost_dav::itip::{
    self, Answer, EventSuggestionView, InvitationView, Restore, SchedulingError,
};
use gpui::Context;
use rusqlite::Connection;

use crate::calendar_ui::invitation::{InvitationEvent, SuggestionAction};
use crate::calendar_ui::{self as cal, DeclinedAction, RsvpPartstat};
use crate::chrome::toast::{Countdown, Toast, ToastAction, ToastCommand, ToastKind};
use crate::shell::{Shell, ShellView};

use super::calendar::new_uid;
use super::calendar_instances;
use super::calendar_organizer::InvitationOutbox;

/// The cards above one mail.
#[derive(Clone, Debug, Default)]
pub(crate) struct MailCards {
    pub message_id: i64,
    pub invitations: Vec<InvitationView>,
    pub suggestions: Vec<EventSuggestionView>,
}

/// Reads the cards of the mails in a thread.
pub(super) fn load_cards(
    conn: &Connection,
    messages: impl IntoIterator<Item = i64>,
    now_ms: i64,
) -> Vec<MailCards> {
    let today = Local::now().date_naive().to_string();
    messages
        .into_iter()
        .filter_map(|message_id| {
            let read = || -> Result<MailCards, SchedulingError> {
                Ok(MailCards {
                    message_id,
                    invitations: itip::invitations_of_message(conn, message_id, now_ms)?,
                    suggestions: itip::event_suggestions_of_message(conn, message_id, &today)?,
                })
            };
            // A broken invitation never keeps the mail from being read.
            read()
                .inspect_err(|error| eprintln!("ferripost: invitation not shown: {error}"))
                .ok()
        })
        .collect()
}

impl Shell {
    /// Shows the current state of the cards in the open thread.
    pub(crate) fn refresh_mail_cards(&mut self, cx: &mut Context<Self>) {
        let messages = self.email_sheet.read(cx).message_ids(cx);
        if messages.is_empty() {
            return;
        }
        let db = self.services.db().clone();
        let sheet = self.email_sheet.downgrade();
        let now_ms = Local::now().timestamp_millis();
        let read = cx
            .background_executor()
            .spawn(async move { db.read(|conn| Ok(load_cards(conn, messages, now_ms))) });
        cx.spawn(async move |_, cx| {
            if let Ok(cards) = read.await {
                let _ = sheet.update(cx, |sheet, cx| sheet.set_cards(cards, cx));
            }
        })
        .detach();
    }

    pub(super) fn on_invitation_event(&mut self, event: &InvitationEvent, cx: &mut Context<Self>) {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let db = self.services.db();
        match event {
            InvitationEvent::Answer {
                invitation,
                answer,
                countdown,
            } => self.hold_answer(*invitation, answer, countdown.clone(), cx),
            InvitationEvent::Undo(id) => self.undo_answer(*id, cx),
            InvitationEvent::SendNow(id) => {
                let sent = db.write_err(|tx| itip::commit_answer(tx, &outbox, *id, now_ms));
                self.dismiss_answer_toast(*id, cx);
                self.invitation_changed(sent, cx);
            }
            InvitationEvent::Retry(id, partstat) => {
                let answer = Answer::new(*partstat);
                let sent = db
                    .write_err(|tx| itip::respond_to_invitation(tx, &outbox, *id, &answer, now_ms));
                self.invitation_changed(sent, cx);
            }
            InvitationEvent::RemoveCancelled {
                invitation,
                accept_unverified,
            } => {
                let removed = db.write_err(|tx| {
                    itip::remove_cancelled_event(tx, *invitation, *accept_unverified, now_ms)
                });
                self.invitation_changed(removed, cx);
            }
            InvitationEvent::ApplyReply(id) => {
                let noted = db.write_err(|tx| itip::apply_unverified_reply(tx, *id, now_ms));
                self.invitation_changed(noted, cx);
            }
            InvitationEvent::Propose {
                invitation,
                proposal,
                organizer,
            } => {
                let sent = db
                    .write_err(|tx| itip::propose_time(tx, &outbox, *invitation, proposal, now_ms));
                if self.invitation_changed(sent, cx) {
                    let lang = self.state.read(cx).language;
                    let text = fmt(lang, StringKey::OtProposalToast, &[("name", organizer)]);
                    self.push_info_toast(text, now_ms, cx);
                    self.email_sheet
                        .update(cx, |sheet, cx| sheet.close_proposal_form(*invitation, cx));
                }
            }
            InvitationEvent::ProposedTime {
                invitation,
                start_utc,
                end_utc,
            } => {
                // Without the user's hours the form only lacks its overview.
                if let Ok(day) = db.read_err(|conn| {
                    itip::day_around_proposal(conn, *invitation, *start_utc, *end_utc)
                }) {
                    self.email_sheet.update(cx, |sheet, cx| {
                        sheet.set_proposal_day(*invitation, *start_utc, &day, cx);
                    });
                }
            }
            InvitationEvent::OpenEvent {
                object_id,
                recurrence_id,
            } => self.focus_event(*object_id, recurrence_id.as_deref(), cx),
            InvitationEvent::OpenThread(key) => self.jump_to_thread(key, cx),
            InvitationEvent::ShowDeclined => {
                self.set_view(ShellView::Calendar, cx);
                self.calendar.view.open_declined();
                self.sync_calendar_state(cx);
            }
            InvitationEvent::Join(url) => {
                if url.starts_with("https://") {
                    cx.open_url(url);
                }
            }
        }
    }

    /// After a change that the calendar, the outbox and the cards show.
    /// Returns whether it worked; else the user reads why not.
    fn invitation_changed(
        &mut self,
        done: Result<(), SchedulingError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let worked = done.is_ok();
        match done {
            Ok(()) => self.answers_carried_out(),
            Err(error) => self.show_invitation_error(&error.into(), cx),
        }
        self.refresh_mail_cards(cx);
        worked
    }

    fn answers_carried_out(&self) {
        self.services.outbox.wake();
        self.services.calendar_sync.request();
        self.services.events().publish(AppEvent::CalendarsRefreshed);
    }

    fn show_invitation_error(&mut self, error: &AppError, cx: &mut Context<Self>) {
        let AppError::User(reason) = error else {
            self.show_error(error, cx);
            return;
        };
        let lang = self.state.read(cx).language;
        let text = fmt(
            lang,
            StringKey::IcFailed,
            &[("reason", reason.localized(lang))],
        );
        self.push_info_toast(text, Local::now().timestamp_millis(), cx);
    }

    fn hold_answer(
        &mut self,
        invitation: i64,
        answer: &Answer,
        countdown: String,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let held = self
            .services
            .db()
            .write_err(|tx| itip::hold_answer(tx, invitation, answer, now_ms));
        self.refresh_mail_cards(cx);
        let until_ms = match held {
            Ok(until_ms) => until_ms,
            Err(error) => {
                self.show_invitation_error(&error.into(), cx);
                return;
            }
        };
        self.dismiss_answer_toast(invitation, cx);
        let lang = self.state.read(cx).language;
        let toast_id = self.toasts.next_id();
        let mut toast = Toast::info(toast_id, countdown.clone(), now_ms);
        toast.kind = ToastKind::Countdown;
        toast.action = Some(ToastAction {
            label: t(lang, StringKey::IcUndo).to_owned(),
            kbd: None,
            command: ToastCommand::UndoAnswer(invitation),
        });
        toast.countdown = Some(Countdown {
            until_ms,
            text_template: countdown,
            done_text: t(lang, StringKey::IcToastDone).to_owned(),
        });
        self.toasts.push(toast, now_ms);
        self.watch_held_answers(cx);
        cx.notify();
    }

    pub(super) fn undo_answer(&mut self, invitation: i64, cx: &mut Context<Self>) {
        let undone = self
            .services
            .db()
            .write(|tx| Ok(itip::undo_answer(tx, invitation)?));
        self.dismiss_answer_toast(invitation, cx);
        if undone.is_err() {
            self.save_failed(cx);
        }
        self.refresh_mail_cards(cx);
    }

    fn dismiss_answer_toast(&mut self, invitation: i64, cx: &mut Context<Self>) {
        let undo = ToastCommand::UndoAnswer(invitation);
        let shown = self
            .toasts
            .current
            .iter()
            .chain(&self.toasts.queue)
            .find(|toast| toast.action.as_ref().is_some_and(|a| a.command == undo))
            .map(|toast| toast.id);
        if let Some(id) = shown {
            self.toasts.dismiss(id, Local::now().timestamp_millis());
            cx.notify();
        }
    }

    /// Waits for held answers and restores and carries out those that are due.
    pub(crate) fn watch_held_answers(&mut self, cx: &mut Context<Self>) {
        self.calendar.held_answers = Some(cx.spawn(async move |shell, cx| {
            loop {
                let due = shell.update(cx, |shell, _| {
                    shell
                        .services
                        .db()
                        .read(|conn| Ok(itip::next_due(conn)?))
                        .ok()
                        .flatten()
                });
                let Ok(Some(due)) = due else {
                    return;
                };
                let wait = due - Local::now().timestamp_millis();
                if let Ok(wait) = u64::try_from(wait) {
                    cx.background_executor()
                        .timer(Duration::from_millis(wait))
                        .await;
                }
                let Ok(true) = shell.update(cx, Self::commit_held_answers) else {
                    return;
                };
            }
        }));
    }

    /// Returns whether to go on waiting for others.
    fn commit_held_answers(&mut self, cx: &mut Context<Self>) -> bool {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let done = self
            .services
            .db()
            .write_err(|tx| itip::commit_due(tx, &outbox, now_ms));
        match done {
            Ok(0) => true,
            Ok(_) => {
                self.answers_carried_out();
                self.load_declined(cx);
                self.refresh_mail_cards(cx);
                true
            }
            Err(error) => {
                self.show_invitation_error(&error.into(), cx);
                false
            }
        }
    }

    /// The buttons in the list of declined events.
    pub(crate) fn declined_action(
        &mut self,
        id: i64,
        action: DeclinedAction,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let mut held = false;
        let done: Result<(), SchedulingError> = self.services.db().write_err(|tx| match action {
            DeclinedAction::Delete => Ok(itip::delete_declined(tx, id)?),
            DeclinedAction::Undo => Ok(itip::undo_restore(tx, id)?),
            DeclinedAction::RestoreNow => itip::commit_restore(tx, &outbox, id, now_ms),
            DeclinedAction::Restore(partstat) => {
                let restore = Restore {
                    partstat,
                    calendar_id: None,
                };
                held = true;
                itip::hold_restore(tx, id, restore, now_ms).map(|_| ())
            }
        });
        match done {
            Ok(()) if held => self.watch_held_answers(cx),
            Ok(()) if action == DeclinedAction::RestoreNow => {
                self.answers_carried_out();
                self.toast_key(StringKey::DcRestored, cx);
            }
            Ok(()) => {}
            Err(error) => self.show_invitation_error(&error.into(), cx),
        }
        self.load_declined(cx);
        self.sync_calendar_state(cx);
    }

    /// Answers from the event editor go out at once.
    pub(super) fn inline_rsvp_from_editor(
        &mut self,
        invitation_id: i64,
        partstat: RsvpPartstat,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let answer = Answer::new(partstat);
        let sent = self.services.db().write_err(|tx| {
            itip::respond_to_invitation(tx, &outbox, invitation_id, &answer, now_ms)
        });
        if let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() {
            editor.update(cx, |editor, cx| editor.set_rsvp_busy(false, cx));
        }
        if self.invitation_changed(sent, cx) {
            self.toast_key(StringKey::CvRsvpSent, cx);
            if partstat == RsvpPartstat::Declined {
                self.calendar.view.close_editor();
            }
            self.sync_calendar_state(cx);
        }
    }

    /// Jumps to an event: its day in the calendar, with the editor open.
    /// After a click on a reminder or its "Join" button.
    pub(super) fn open_reminded_event(
        &mut self,
        object_id: i64,
        recurrence_id: Option<&str>,
        join: bool,
        cx: &mut Context<Self>,
    ) {
        if join {
            let link = self.services.db().read(|conn| {
                Ok(ferripost_dav::calendar::stored_join_link(
                    conn,
                    object_id,
                    recurrence_id,
                )?)
            });
            if let Ok(Some(url)) = link {
                self.open_join_url(&url, cx);
                return;
            }
        }
        super::main_window::show(cx);
        self.focus_event(object_id, recurrence_id, cx);
    }

    pub(crate) fn focus_event(
        &mut self,
        object_id: i64,
        recurrence_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let found = self.services.db().read(|conn| {
            Ok(calendar_instances::of_event(
                conn,
                object_id,
                recurrence_id,
                now_ms,
            )?)
        });
        let instance = match found {
            Ok(Some(instance)) => instance,
            // The event is gone in the meantime.
            Ok(None) => {
                self.refresh_mail_cards(cx);
                return;
            }
            Err(_) => {
                self.read_failed(cx);
                return;
            }
        };
        self.set_view(ShellView::Calendar, cx);
        let day = instance.start_day.or_else(|| {
            chrono::DateTime::from_timestamp_millis(instance.start_utc)
                .map(|at| at.with_timezone(&Local).date_naive())
        });
        if let Some(day) = day {
            self.calendar.view.set_anchor(day);
        }
        self.open_calendar_editor(&instance, cx);
    }

    pub(super) fn on_suggestion_action(
        &mut self,
        id: i64,
        action: SuggestionAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            SuggestionAction::Add => self.add_suggested_event(id, cx),
            SuggestionAction::Edit => self.edit_suggested_event(id, cx),
            SuggestionAction::Dismiss => {
                let dismissed = self
                    .services
                    .db()
                    .write(|tx| Ok(itip::dismiss_event_suggestion(tx, id)?));
                if dismissed.is_err() {
                    self.save_failed(cx);
                }
                self.refresh_mail_cards(cx);
            }
        }
    }

    fn add_suggested_event(&mut self, id: i64, cx: &mut Context<Self>) {
        let now_ms = Local::now().timestamp_millis();
        let lang = self.state.read(cx).language;
        let added = self
            .services
            .db()
            .write_err(|tx| itip::accept_event_suggestion(tx, id, &new_uid()?, lang, now_ms));
        match added {
            Ok((title, _)) => {
                self.answers_carried_out();
                let text = fmt(lang, StringKey::ToastEventAdded, &[("title", &title)]);
                self.push_info_toast(text, now_ms, cx);
            }
            Err(error) => {
                self.services.report("suggested event", &error);
                self.toast_key(StringKey::ToastEventAddFailed, cx);
            }
        }
        self.refresh_mail_cards(cx);
    }

    /// Opens the editor with the suggestion. It counts as done once the
    /// editor has saved.
    fn edit_suggested_event(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(suggestion) = self.email_sheet.read(cx).suggestion(id, cx) else {
            return;
        };
        let Some(form) = cal::form_from_suggestion(&suggestion) else {
            self.toast_key(StringKey::ToastEventAddFailed, cx);
            return;
        };
        let calendar_id = form.calendar_id;
        self.set_view(ShellView::Calendar, cx);
        self.calendar.view.set_anchor(form.start_date);
        self.calendar.view.open_new(form, 0);
        self.calendar.view.suggestion = Some(id);
        self.sync_calendar_state(cx);
        if let Some(calendar_id) = calendar_id {
            let shell = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.hydrate_open_editor(calendar_id, None, cx);
                });
            });
        }
    }
}
