//! Organizer tools & invitation orchestration for `Shell`:
//! - Loads `InviteSettings`, `EventSchedulingInfo`, and local free/busy into `EventEditor`
//! - Merges mail-history + CardDAV contact suggestions for attendee autocomplete
//! - Handles `SaveEventRequest` (with attendees, roles, `notify_attendees`, guest message)
//! - Handles `DeleteEventRequest` (with `EditScope` and optional cancellation mail)
//! - Handles Remind guests, Send again, Send as information (`METHOD:PUBLISH`),
//!   inline RSVP from EventEditor, and safe CANCEL removal.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{Local, TimeZone};
use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{
    AppError, AppEvent, CalendarId, ORG_CONFIG, https_address, parse_meeting_rooms,
};
use ferripost_dav::calendar::{self as dav, EditScope, PatchAttendee};
use ferripost_dav::itip::{
    self, ItipMail, ItipOutbox, Partstat, RemoveCancelledOutcome, SchedulingError,
    SchedulingOptions, load_scheduling_info, remove_cancelled_event,
};
use ferripost_db::repos;
use ferripost_mail::outbox::{CalendarMessage, EventDrivenOutboxWorker, OutboxPayload};
use gpui::Context;
use rusqlite::Connection;

use crate::calendar_ui::{
    self as cal, AvailabilityStatus, BusyInterval, CalendarEditScope, ContactSuggestion,
    DeleteEventRequest, InviteSettings, PersonAvailability, RsvpPartstat, SaveEventRequest,
};
use crate::shell::{Shell, ShellView};

use super::calendar::{edit_patch, existing_attendees, form_patch, new_uid};
use super::services::dav_sq;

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

    /// Populates `InviteSettings`, `EventSchedulingInfo`, and `AvailabilityStrip`
    /// onto the currently open `EventEditor` (if any).
    pub(super) fn hydrate_open_editor(
        &self,
        calendar_id: i64,
        object_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let settings = self.load_invite_settings();
        let info = self
            .services
            .db()
            .read(|conn| load_scheduling_info(conn, calendar_id, object_id).map_err(dav_sq))
            .ok()
            .flatten();

        let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() else {
            return;
        };
        let form = editor.read(cx).form().clone();
        let attendees = editor.read(cx).attendees().to_vec();
        let availability = self.compute_editor_availability(
            &form,
            &attendees,
            info.as_ref().and_then(|i| i.own_address.as_deref()),
            object_id,
        );
        editor.update(cx, |ed, cx| {
            ed.set_invite_settings(settings, cx);
            ed.set_scheduling_info(info, cx);
            ed.set_availability(availability, cx);
        });
    }

    /// Shows what a mail to the guests changed in the open editor.
    fn reload_scheduling_info(&self, cx: &mut Context<Self>) {
        if let Some(cal::EditorTarget::Existing { object_id, .. }) =
            &self.calendar_state.editor_state
            && let Some(editor) = self.calendar_sheet.read(cx).editor()
            && let Some(calendar_id) = editor.read(cx).form().calendar_id
        {
            self.hydrate_open_editor(calendar_id, Some(*object_id), cx);
        }
    }

    fn compute_editor_availability(
        &self,
        form: &cal::EventForm,
        attendees: &[cal::CalendarAttendee],
        own_address: Option<&str>,
        exclude_object_id: Option<i64>,
    ) -> Vec<PersonAvailability> {
        if form.all_day || attendees.is_empty() {
            return Vec::new();
        }
        let start_day = form.start_date;
        let win_start = Local
            .from_local_datetime(&start_day.and_hms_opt(0, 0, 0).unwrap_or_default())
            .earliest()
            .map_or(0, |dt| dt.timestamp_millis());
        let win_end = win_start + 14 * 86_400_000;

        let my_set: HashSet<String> = self
            .accounts
            .iter()
            .map(|a| a.email.to_ascii_lowercase())
            .chain(own_address.map(str::to_ascii_lowercase))
            .collect();
        let now_ms = Local::now().timestamp_millis();
        let input = itip::SelfBusyInput {
            range_start: win_start,
            range_end: win_end,
            calendar_ids: None,
            exclude_object_id,
        };
        let self_busy = self
            .services
            .db()
            .read(|conn| Ok(itip::self_busy(conn, &input, &my_set, now_ms)))
            .unwrap_or_default();

        let mut rows = vec![PersonAvailability {
            email: own_address.unwrap_or("").to_owned(),
            label: own_address.unwrap_or("you").to_owned(),
            is_self: true,
            status: AvailabilityStatus::Ok,
            busy: self_busy
                .into_iter()
                .map(|b| BusyInterval {
                    start_utc: b.start_utc,
                    end_utc: b.end_utc,
                    tentative: b.busy_type == itip::BusyType::BusyTentative,
                })
                .collect(),
        }];

        for att in attendees {
            if own_address.is_some_and(|o| o.eq_ignore_ascii_case(&att.email)) {
                continue;
            }
            rows.push(PersonAvailability {
                email: att.email.clone(),
                label: att.name.clone().unwrap_or_else(|| att.email.clone()),
                is_self: false,
                status: AvailabilityStatus::Unavailable,
                busy: Vec::new(),
            });
        }
        rows
    }

    /// Merges mail-history contacts and CardDAV contacts for attendee autocomplete.
    pub(super) fn query_calendar_contacts(&mut self, query: &str, cx: &mut Context<Self>) {
        let q = query.trim().to_owned();
        if q.is_empty() {
            if let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() {
                editor.update(cx, |ed, cx| ed.set_contact_suggestions(Vec::new(), cx));
            }
            return;
        }
        let cal_account_ids: Vec<i64> = self
            .services
            .calendar_accounts()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, _)| id)
            .collect();

        let merged = self
            .services
            .db()
            .read(|conn| {
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                if let Ok(mail_hits) = repos::suggest_contacts(conn, &q, 8) {
                    for hit in mail_hits {
                        let lower = hit.addr.to_ascii_lowercase();
                        if seen.insert(lower) {
                            out.push(ContactSuggestion {
                                email: hit.addr,
                                name: hit.name,
                            });
                        }
                    }
                }
                for acc_id in &cal_account_ids {
                    if let Ok(dav_hits) =
                        ferripost_dav::contacts::suggest_contacts(conn, *acc_id, &q, 8)
                    {
                        for email in dav_hits {
                            let lower = email.to_ascii_lowercase();
                            if seen.insert(lower) {
                                out.push(ContactSuggestion { email, name: None });
                            }
                        }
                    }
                }
                Ok(out)
            })
            .unwrap_or_default();

        if let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() {
            editor.update(cx, |ed, cx| ed.set_contact_suggestions(merged, cx));
        }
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
        let saved = self
            .services
            .db()
            .write_err(|tx| save_event(tx, req, existing_object_id, rid, now_ms));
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
        let Some(target) = self.calendar_state.delete_target.take() else {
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
    pub(super) fn guests_to_tell(&self, object_id: i64) -> Option<usize> {
        let found = self.services.db().read(|conn| {
            let Some(object) = dav::repo::get_object(conn, object_id).map_err(dav_sq)? else {
                return Ok(None);
            };
            let info =
                load_scheduling_info(conn, object.calendar_id, Some(object_id)).map_err(dav_sq)?;
            let (guests, _) = existing_attendees(&object, None);
            Ok(info
                .filter(|info| info.organizer_is_me && !info.server_sends)
                .map(|_| guests.len())
                .filter(|count| *count > 0))
        });
        found.ok().flatten()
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
        self.calendar_state.close_editor();
        self.calendar_state.set_quick(None);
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

    /// Handles inline RSVP clicks inside `EventEditor` for foreign invitations.
    pub(super) fn inline_rsvp_from_editor(
        &mut self,
        invitation_id: i64,
        partstat: RsvpPartstat,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let dav_ps = match partstat {
            RsvpPartstat::Accepted => Partstat::Accepted,
            RsvpPartstat::Tentative => Partstat::Tentative,
            RsvpPartstat::Declined => Partstat::Declined,
        };
        let res = self.services.db().write(|tx| {
            itip::answers::record_pending_answer(tx, invitation_id, dav_ps, None, now_ms)
                .map_err(|_| rusqlite::Error::InvalidQuery)
        });
        if let Some(editor) = self.calendar_sheet.read(cx).editor().cloned() {
            editor.update(cx, |ed, cx| ed.set_rsvp_busy(false, cx));
        }
        match res {
            Ok(_) => {
                let lang = self.state.read(cx).language;
                let msg = ferripost_core::i18n::t(lang, StringKey::CvRsvpSent).to_owned();
                self.push_info_toast(msg, now_ms, cx);
                if partstat == RsvpPartstat::Declined {
                    self.calendar_state.close_editor();
                }
                self.sync_calendar_state(cx);
            }
            Err(_) => self.read_failed(cx),
        }
    }

    /// Safely removes the local event referenced by a `CANCEL` invitation.
    #[allow(dead_code)]
    pub(crate) fn remove_cancelled_invitation(
        &mut self,
        invitation_id: i64,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let res = self
            .services
            .db()
            .write(|tx| remove_cancelled_event(tx, invitation_id, now_ms).map_err(dav_sq));
        match res {
            Ok(RemoveCancelledOutcome::Removed) => {
                self.reload_calendars(cx);
                let lang = self.state.read(cx).language;
                let msg = ferripost_core::i18n::t(lang, StringKey::IcCanceledRemoved).to_owned();
                self.push_info_toast(msg, now_ms, cx);
            }
            Ok(RemoveCancelledOutcome::AlreadyGone) => {
                let lang = self.state.read(cx).language;
                let msg = ferripost_core::i18n::t(lang, StringKey::IcCanceledNotThere).to_owned();
                self.push_info_toast(msg, now_ms, cx);
            }
            _ => self.read_failed(cx),
        }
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
        };
        self.0
            .enqueue(tx, mail.mail_account_id, &payload, Duration::ZERO)
            .map(|(id, _)| id)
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
