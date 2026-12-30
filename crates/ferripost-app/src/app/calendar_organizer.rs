//! Organizer tools & invitation orchestration for `Shell`:
//! - Loads `InviteSettings` and `EventSchedulingInfo` into `EventEditor`
//! - Suggests guests
//! - Handles `SaveEventRequest` (with attendees, roles, `notify_attendees`, guest message)
//! - Handles `DeleteEventRequest` (with `EditScope` and optional cancellation mail)
//! - Handles Remind guests, Send again, Send as information (`METHOD:PUBLISH`),
//!   and the thread of a guest's proposal.

use std::time::Duration;

use chrono::Local;
use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{
    AppError, AppEvent, CalendarId, ORG_CONFIG, https_address, parse_meeting_rooms,
};
use ferripost_dav::calendar::{self as dav, EditScope, PatchAttendee};
use ferripost_dav::itip::{
    self, ItipMail, ItipOutbox, SchedulingError, SchedulingOptions, load_scheduling_info,
};
use ferripost_db::{DbError, repos};
use ferripost_mail::outbox::{CalendarMessage, EventDrivenOutboxWorker, OutboxPayload};
use gpui::Context;
use rusqlite::Connection;

use crate::calendar_ui::{
    self as cal, CalendarEditScope, ContactSuggestion, DeleteEventRequest, InviteSettings,
    SaveEventRequest,
};
use crate::shell::{Shell, ShellView};

use super::busy_times::busy_loader;
use super::calendar::{edit_patch, existing_attendees, form_patch, new_uid};

impl Shell {
    /// Loads `meetings.rooms`, `meetings.jitsiServer`, `calendar.guestUpdates`,
    /// and mandatory-encryption status for `EventEditor`.
    pub(super) fn load_invite_settings(&self) -> InviteSettings {
        let Ok(settings) = self.services.db().read(|conn| {
            let guest_updates = repos::get_setting(conn, "calendar.guestUpdates")?
                .filter(|v| v == "ask" || v == "auto")
                .unwrap_or_else(|| "ask".to_owned());
            let jitsi = repos::get_setting(conn, "meetings.jitsiServer")?
                .and_then(|v| https_address(Some(&v)));
            let rooms = repos::get_setting(conn, "meetings.rooms")?
                .and_then(|v| parse_meeting_rooms(Some(&v)))
                .unwrap_or_default();
            Ok(InviteSettings {
                guest_updates,
                jitsi_server: jitsi,
                rooms,
                require_encryption: ORG_CONFIG.encryption.require_encryption,
            })
        }) else {
            return InviteSettings::default();
        };
        settings
    }

    /// Tells the open editor about the meeting settings, the account behind the
    /// calendar and how to look up free times.
    pub(super) fn hydrate_open_editor(
        &mut self,
        calendar_id: i64,
        object_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let settings = self.load_invite_settings();
        let info = self
            .services
            .db()
            .read(|conn| Ok(load_scheduling_info(conn, calendar_id, object_id)?));
        let info = info.unwrap_or_else(|_| {
            self.read_failed(cx);
            None
        });

        let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() else {
            return;
        };
        editor.update(cx, |ed, cx| {
            ed.set_invite_settings(settings, cx);
            ed.set_scheduling_info(info, cx);
            ed.set_busy_loader(busy_loader(&self.services, object_id), cx);
        });
        // Another calendar can belong to another account.
        self.calendar._edited = Some(cx.observe(&editor, move |shell, editor, cx| {
            let chosen = editor.read(cx).form().calendar_id;
            if let Some(chosen) = chosen.filter(|chosen| *chosen != calendar_id) {
                shell.hydrate_open_editor(chosen, object_id, cx);
            }
        }));
    }

    /// Shows what a mail to the guests changed in the open editor.
    fn reload_scheduling_info(&mut self, cx: &mut Context<Self>) {
        if let Some(cal::EditorTarget::Existing { object_id, .. }) =
            &self.calendar.view.editor_state
            && let Some(editor) = self.calendar_sheet.read(cx).editor()
            && let Some(calendar_id) = editor.read(cx).form().calendar_id
        {
            self.hydrate_open_editor(calendar_id, Some(*object_id), cx);
        }
    }

    /// Suggests guests for what was typed.
    pub(super) fn query_calendar_contacts(&mut self, query: &str, cx: &mut Context<Self>) {
        let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() else {
            return;
        };
        let found = if query.trim().is_empty() {
            Vec::new()
        } else {
            self.services
                .db()
                .read_err(|conn| repos::suggest_contacts(conn, query, 8))
                .unwrap_or_default()
        };
        let suggestions = found
            .into_iter()
            .map(|contact| ContactSuggestion {
                email: contact.addr,
                name: contact.name,
            })
            .collect();
        editor.update(cx, |editor, cx| {
            editor.set_contact_suggestions(suggestions, cx);
        });
    }

    /// Saves what the event editor holds and plans the mails to the guests.
    pub(super) fn save_calendar_event_request(
        &mut self,
        req: &SaveEventRequest,
        existing_object_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let rid = existing_object_id.and_then(|id| self.edit_rid(id).map(str::to_owned));
        let suggestion = self.calendar.view.edited_suggestion();
        let saved = self.services.db().write_err(|tx| {
            let calendar = save_event(tx, req, existing_object_id, rid, now_ms)?;
            if let Some(id) = suggestion {
                itip::settle_event_suggestion(tx, id)?;
            }
            Ok::<_, SchedulingError>(calendar)
        });
        self.event_changed(saved.map_err(AppError::from), cx);
    }

    /// Deletes an event, an occurrence or the rest of a series.
    pub(super) fn delete_calendar_event_request(
        &mut self,
        object_id: i64,
        req: DeleteEventRequest,
        cx: &mut Context<Self>,
    ) {
        let rid = self.edit_rid(object_id).map(str::to_owned);
        self.delete_event(object_id, rid.as_deref(), req, cx);
    }

    /// Deletes what the delete dialog asked about.
    pub(super) fn delete_target(
        &mut self,
        scope: Option<CalendarEditScope>,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.calendar.view.delete_target.take() else {
            return;
        };
        let request = DeleteEventRequest {
            scope,
            notify_attendees: target.guests.map(|_| target.notify),
            message: None,
        };
        let rid = target.recurrence_id.as_deref();
        self.delete_event(target.object_id, rid, request, cx);
        self.sync_calendar_state(cx);
    }

    /// How many guests hear of a deletion from Ferripost.
    pub(super) fn guests_to_tell(&self, object_id: i64) -> Result<Option<usize>, DbError> {
        self.services.db().read(|conn| {
            let Some(object) = dav::repo::get_object(conn, object_id)? else {
                return Ok(None);
            };
            let info = load_scheduling_info(conn, object.calendar_id, Some(object_id))?;
            let (guests, _) = existing_attendees(&object, None);
            Ok(info
                .filter(|info| info.organizer_is_me && !info.server_sends)
                .map(|_| guests.len())
                .filter(|count| *count > 0))
        })
    }

    fn delete_event(
        &mut self,
        object_id: i64,
        rid: Option<&str>,
        req: DeleteEventRequest,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let options = SchedulingOptions {
            notify: req.notify_attendees,
            message: req.message,
        };
        let scope = edit_scope(req.scope, rid);
        let deleted = self
            .services
            .db()
            .write_err(|tx| itip::delete_event(tx, object_id, scope, rid, &options, now_ms));
        self.event_changed(deleted.map_err(AppError::from), cx);
    }

    /// The editor closes and the change goes to the server at once; mails to
    /// guests leave after that.
    fn event_changed(&mut self, calendar: Result<i64, AppError>, cx: &mut Context<Self>) {
        let calendar_id = match calendar {
            Ok(id) => id,
            Err(error) => {
                self.show_error(&error, cx);
                return;
            }
        };
        if let Ok(id) = CalendarId::try_from(calendar_id) {
            self.services
                .events()
                .publish(AppEvent::CalendarChanged(id));
        }
        self.services.calendar_sync.request();
        self.calendar.view.close_editor();
        self.calendar.view.set_quick(None);
        self.sync_calendar_state(cx);
    }

    /// Asks guests who have not answered for an answer.
    pub(super) fn remind_guests(
        &mut self,
        object_id: i64,
        emails: &[String],
        message: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let asked = self
            .services
            .db()
            .write_err(|tx| itip::remind_guests(tx, &outbox, object_id, emails, message, now_ms));
        self.guest_mail_queued(asked, StringKey::OtReminderSent, cx);
        self.reload_scheduling_info(cx);
    }

    /// Sends one guest the invitation again.
    pub(super) fn resend_invitation(
        &mut self,
        object_id: i64,
        email: &str,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let sent = self.services.db().write_err(|tx| {
            itip::resend_invitation(tx, &outbox, object_id, email, now_ms)
                .map(|()| vec![email.to_owned()])
        });
        self.guest_mail_queued(sent, StringKey::OtSentAgain, cx);
        self.reload_scheduling_info(cx);
    }

    /// Sends an event for information (`METHOD:PUBLISH`): nobody is asked for
    /// an answer.
    pub(super) fn publish_calendar_event(
        &mut self,
        object_id: i64,
        recipients: &[String],
        message: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let outbox = InvitationOutbox(&self.services.outbox);
        let sent = self.services.db().write_err(|tx| {
            itip::send_as_information(tx, &outbox, object_id, recipients, message, now_ms)
        });
        self.guest_mail_queued(sent, StringKey::OtInfoSent, cx);
    }

    fn guest_mail_queued(
        &mut self,
        sent: Result<Vec<String>, SchedulingError>,
        done: StringKey,
        cx: &mut Context<Self>,
    ) {
        let sent = match sent {
            Ok(sent) => sent,
            Err(error) => {
                self.show_error(&error.into(), cx);
                return;
            }
        };
        self.services.outbox.wake();
        let lang = self.state.read(cx).language;
        let who = match sent.as_slice() {
            [one] => one.clone(),
            more => fmt(
                lang,
                StringKey::IvGuestsN,
                &[("n", &more.len().to_string())],
            ),
        };
        let text = fmt(lang, done, &[("who", &who)]);
        self.push_info_toast(text, Local::now().timestamp_millis(), cx);
    }

    pub(super) fn open_proposal_thread_from_editor(
        &mut self,
        thread_key: &str,
        cx: &mut Context<Self>,
    ) {
        self.set_view(ShellView::Inbox, cx);
        self.open_thread(thread_key.to_owned(), cx);
    }
}

/// Puts invitation mails into the outbox. They cannot be taken back: the
/// guests' copy has to follow the calendar.
pub(super) struct InvitationOutbox<'a>(pub(super) &'a EventDrivenOutboxWorker);

impl ItipOutbox for InvitationOutbox<'_> {
    fn queue(&self, tx: &Connection, mail: &ItipMail) -> Result<i64, AppError> {
        let payload = OutboxPayload {
            // Calendar programs cannot read an encrypted invitation.
            encrypt: Some(false),
            from: None,
            to: mail.to.clone(),
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: mail.content.subject.clone(),
            text_body: mail.content.text.clone(),
            html_body: Some(mail.content.html.clone()),
            reply_to_message_id: None,
            in_reply_to: None,
            references: Vec::new(),
            attachments: Vec::new(),
            draft: None,
            calendar: Some(CalendarMessage {
                method: mail.method.as_str().to_owned(),
                content: mail.ics.clone(),
            }),
            unsubscribes: None,
        };
        Ok(self
            .0
            .enqueue(tx, mail.mail_account_id, &payload, Duration::ZERO)
            .map(|(id, _)| id)?)
    }
}

/// Returns the calendar the event is in.
fn save_event(
    tx: &Connection,
    req: &SaveEventRequest,
    existing: Option<i64>,
    rid: Option<String>,
    now_ms: i64,
) -> Result<i64, SchedulingError> {
    let calendar_id = req.form.calendar_id.ok_or(AppError::InvalidInput)?;
    let options = SchedulingOptions {
        notify: req.notify_attendees,
        message: req.message.clone(),
    };
    let attendees = req
        .attendees
        .iter()
        .map(|guest| PatchAttendee {
            email: guest.email.clone(),
            name: guest.name.clone(),
            role: guest.role.clone(),
        })
        .collect();
    let Some(object_id) = existing else {
        let mut patch = form_patch(&req.form)?;
        patch.attendees = (!req.attendees.is_empty()).then_some(attendees);
        itip::create_event(tx, calendar_id, &new_uid()?, patch, &options, now_ms)?;
        return Ok(calendar_id);
    };
    let object = dav::repo::get_object(tx, object_id)?
        .filter(|object| object.calendar_id == calendar_id)
        .ok_or(AppError::Unavailable)?;
    let scope = edit_scope(req.scope, rid.as_deref());
    let mut patch = edit_patch(&object, rid.as_deref(), scope, &req.form)?;
    if guests_changed(&object, rid.as_deref(), &req.attendees) {
        patch.attendees = Some(attendees);
    }
    let args = dav::UpdateArgs {
        scope,
        recurrence_id: rid,
        patch,
    };
    itip::update_event(tx, object_id, args, &new_uid()?, &options, now_ms)?;
    Ok(calendar_id)
}

/// Whether the list of guests or their roles differ from the stored event.
/// Rewriting an unchanged list would freeze it for this occurrence.
fn guests_changed(
    object: &dav::CalObjectRow,
    rid: Option<&str>,
    edited: &[cal::CalendarAttendee],
) -> bool {
    let key = |guest: &cal::CalendarAttendee| {
        (
            guest.email.to_ascii_lowercase(),
            guest.name.clone(),
            guest.role.clone(),
        )
    };
    let (stored, _) = existing_attendees(object, rid);
    !stored.iter().map(key).eq(edited.iter().map(key))
}

/// Without an answer, an open occurrence stands for itself.
fn edit_scope(chosen: Option<CalendarEditScope>, rid: Option<&str>) -> EditScope {
    match chosen {
        Some(CalendarEditScope::This) => EditScope::This,
        Some(CalendarEditScope::Following) => EditScope::Following,
        Some(CalendarEditScope::All) => EditScope::All,
        None if rid.is_some() => EditScope::This,
        None => EditScope::All,
    }
}
