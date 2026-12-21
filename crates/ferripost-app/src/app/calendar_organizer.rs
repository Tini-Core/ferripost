//! Organizer tools & invitation orchestration for `Shell`:
//! - Loads `InviteSettings`, `EventSchedulingInfo`, and local free/busy into `EventEditor`
//! - Merges mail-history + CardDAV contact suggestions for attendee autocomplete
//! - Handles `SaveEventRequest` (with attendees, roles, `notify_attendees`, guest message)
//! - Handles `DeleteEventRequest` (with `EditScope` and optional cancellation mail)
//! - Handles Remind guests, Send again, Send as information (`METHOD:PUBLISH`),
//!   inline RSVP from EventEditor, and safe CANCEL removal.

use std::collections::HashSet;

use chrono::{Local, TimeZone};
use ferripost_core::i18n::StringKey;
use ferripost_core::{AppEvent, CalendarId, ORG_CONFIG, https_address, parse_meeting_rooms};
use ferripost_dav::calendar::{self as dav, EditScope, PatchAttendee, PatchOrganizer};
use ferripost_dav::itip::{
    self, DeliveryState, Partstat, RemoveCancelledOutcome, build_cancel_ics,
    build_publish_ics_with_comment, build_request_ics, dequeue_itip, enqueue_itip,
    invite_recipients, load_scheduling_info, normalize_sequence, ready_itip_queue,
    record_queued_mail, remove_cancelled_event, server_sends_invitations,
};
use ferripost_db::{DbHandle, repos};
use gpui::Context;

use crate::calendar_ui::{
    self as cal, AvailabilityStatus, BusyInterval, CalendarEditScope, ContactSuggestion,
    DeleteEventRequest, InviteSettings, PersonAvailability, RsvpPartstat, SaveEventRequest,
};
use crate::shell::{Shell, ShellView};

use super::calendar::{existing_form, form_patch, new_uid};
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
            let enc_default = repos::get_setting(conn, "pgp.encryptDefault")?
                .is_some_and(|v| v == "1" || v == "true");
            let require_encryption = enc_default || ORG_CONFIG.encryption.require_encryption;
            Ok(InviteSettings {
                guest_updates,
                jitsi_server: jitsi,
                rooms,
                require_encryption,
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
        let mail_addresses: Vec<String> = self.accounts.iter().map(|a| a.email.clone()).collect();
        let info = self
            .services
            .db()
            .read(|conn| {
                load_scheduling_info(conn, calendar_id, object_id, &mail_addresses).map_err(dav_sq)
            })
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

    /// Rich save from `EventEditor` supporting attendee lists, roles,
    /// Save-without-notifying, guest message, and iTIP queueing.
    pub(super) fn save_calendar_event_request(
        &mut self,
        req: &SaveEventRequest,
        existing_object_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let Some(calendar_id) = req.form.calendar_id else {
            self.read_failed(cx);
            return;
        };
        let now_ms = Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let mail_account_id = self.first_mail_account_id();

        let result = db.write(|tx| {
            let calendar = dav::repo::get_calendar(tx, calendar_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            if calendar.read_only {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let account = dav::repo::get_cal_account(tx, calendar.account_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let server_sends = server_sends_invitations(&account);
            let own = super::caldav::own_address(&account).or_else(|| {
                account
                    .username
                    .contains('@')
                    .then(|| account.username.to_ascii_lowercase())
            });

            let mut patch = form_patch(&req.form)?;
            let mut attendees_list = req.attendees.clone();
            // Also accept any legacy comma-separated `form.guests`.
            for tok in req.form.guests.split([',', ';']) {
                let email = tok.trim().to_ascii_lowercase();
                if email.contains('@')
                    && !attendees_list
                        .iter()
                        .any(|a| a.email.eq_ignore_ascii_case(&email))
                {
                    attendees_list.push(cal::CalendarAttendee {
                        email,
                        name: None,
                        role: "REQ-PARTICIPANT".to_owned(),
                        partstat: "NEEDS-ACTION".to_owned(),
                        rsvp: true,
                    });
                }
            }
            let has_guests = !attendees_list.is_empty();
            if has_guests || existing_object_id.is_some() {
                patch.attendees = Some(
                    attendees_list
                        .iter()
                        .map(|a| PatchAttendee {
                            email: a.email.clone(),
                            name: a.name.clone(),
                            role: a.role.clone(),
                        })
                        .collect(),
                );
            }
            if has_guests && let Some(ref addr) = own {
                patch.organizer = Some(Some(PatchOrganizer {
                    email: addr.clone(),
                    name: None,
                    client_schedules: !server_sends,
                }));
            }

            let notify = req.notify_attendees.unwrap_or(true);

            match existing_object_id {
                None => {
                    let uid = new_uid().map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let ics = dav::edit::create_patched_event(&patch, &uid, now_ms)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let object_id = dav::repo::enqueue_create(tx, &calendar, &uid, &ics, now_ms)
                        .map_err(dav_sq)?;
                    dav::repo::materialize_instances(tx, object_id, None).map_err(dav_sq)?;

                    if notify && !server_sends && has_guests {
                        let recips = invite_recipients(&ics, own.as_deref());
                        if !recips.is_empty()
                            && let Ok(req_ics) =
                                build_request_ics(&ics, now_ms, req.message.as_deref())
                        {
                            let from = own.as_deref().unwrap_or(&account.username);
                            let subj = if req.form.summary.trim().is_empty() {
                                "Invitation".to_owned()
                            } else {
                                req.form.summary.trim().to_owned()
                            };
                            let body = req.message.clone().unwrap_or_default();
                            let json = serde_json::to_string(&recips).unwrap_or_default();
                            let _ = enqueue_itip(
                                tx, account.id, &uid, "request", &req_ics, &json, &subj, &body,
                                from, now_ms,
                            );
                            let _ = record_queued_mail(
                                tx, &uid, &recips, "REQUEST", None, false, now_ms,
                            );
                        }
                    }
                    Ok(object_id)
                }
                Some(object_id) => {
                    let object = dav::repo::get_object(tx, object_id)
                        .map_err(dav_sq)?
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                    if object.calendar_id != calendar_id {
                        return Err(rusqlite::Error::InvalidQuery);
                    }
                    let rid = self.edit_rid_for(object_id);
                    let original =
                        existing_form(&object, rid).ok_or(rusqlite::Error::InvalidQuery)?;
                    if original.start_date == req.form.start_date
                        && original.end_date == req.form.end_date
                        && original.start_time == req.form.start_time
                        && original.end_time == req.form.end_time
                        && original.all_day == req.form.all_day
                    {
                        patch.time = None;
                    }
                    if req.form.rec_custom.is_some() || original.rec == req.form.rec {
                        patch.rrule = None;
                    }
                    if let Some(time) = &mut patch.time
                        && req.form.tzid == original.tzid
                    {
                        time.tzid.clone_from(&object.tzid);
                    }
                    let scope = match req.scope {
                        Some(CalendarEditScope::This) => EditScope::This,
                        Some(CalendarEditScope::Following) => EditScope::Following,
                        Some(CalendarEditScope::All) => EditScope::All,
                        None => {
                            if rid.is_some() {
                                EditScope::This
                            } else {
                                EditScope::All
                            }
                        }
                    };
                    let args = dav::UpdateArgs {
                        scope,
                        recurrence_id: rid.map(str::to_owned),
                        patch,
                    };
                    let split_uid = new_uid().map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let updated = dav::update_ics(&object.ics, &args, now_ms, &split_uid)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let final_ics = normalize_sequence(&object.ics, &updated.ics, own.as_deref())
                        .map(|r| r.ics)
                        .unwrap_or(updated.ics);

                    dav::repo::enqueue_update(tx, &object, &calendar, &final_ics, now_ms)
                        .map_err(dav_sq)?;
                    dav::repo::materialize_instances(tx, object_id, None).map_err(dav_sq)?;

                    if notify && !server_sends {
                        let old_recips: HashSet<String> =
                            invite_recipients(&object.ics, own.as_deref())
                                .into_iter()
                                .collect();
                        let new_recips = invite_recipients(&final_ics, own.as_deref());
                        let new_set: HashSet<String> = new_recips.iter().cloned().collect();
                        let removed: Vec<String> =
                            old_recips.difference(&new_set).cloned().collect();
                        let from = own.as_deref().unwrap_or(&account.username);
                        let subj = if req.form.summary.trim().is_empty() {
                            "Update".to_owned()
                        } else {
                            req.form.summary.trim().to_owned()
                        };
                        let body = req.message.clone().unwrap_or_default();

                        if !new_recips.is_empty()
                            && let Ok(req_ics) =
                                build_request_ics(&final_ics, now_ms, req.message.as_deref())
                        {
                            let json = serde_json::to_string(&new_recips).unwrap_or_default();
                            let _ = enqueue_itip(
                                tx,
                                account.id,
                                &object.uid,
                                "request",
                                &req_ics,
                                &json,
                                &subj,
                                &body,
                                from,
                                now_ms,
                            );
                            let _ = record_queued_mail(
                                tx,
                                &object.uid,
                                &new_recips,
                                "REQUEST",
                                None,
                                false,
                                now_ms,
                            );
                        }
                        if !removed.is_empty() {
                            let rem_set: HashSet<String> = removed.iter().cloned().collect();
                            if let Ok(cancel_ics) = build_cancel_ics(
                                &object.ics,
                                now_ms,
                                Some(&rem_set),
                                req.message.as_deref(),
                            ) {
                                let json = serde_json::to_string(&removed).unwrap_or_default();
                                let _ = enqueue_itip(
                                    tx,
                                    account.id,
                                    &object.uid,
                                    "cancel-removed",
                                    &cancel_ics,
                                    &json,
                                    &subj,
                                    &body,
                                    from,
                                    now_ms,
                                );
                                let _ = record_queued_mail(
                                    tx,
                                    &object.uid,
                                    &removed,
                                    "CANCEL",
                                    None,
                                    false,
                                    now_ms,
                                );
                            }
                        }
                    }
                    Ok(object_id)
                }
            }
        });

        let _ = mail_account_id;
        match result {
            Ok(_) => {
                if let Ok(id) = CalendarId::try_from(calendar_id) {
                    self.services
                        .events()
                        .publish(AppEvent::CalendarChanged(id));
                }
                self.calendar_state.close_editor();
                self.calendar_state.set_quick(None);
                self.sync_calendar_state(cx);
            }
            Err(_) => {
                self.read_failed(cx);
            }
        }
    }

    /// Rich delete supporting `EditScope` and optional `METHOD:CANCEL` iTIP notification.
    pub(super) fn delete_calendar_event_request(
        &mut self,
        object_id: i64,
        req: DeleteEventRequest,
        cx: &mut Context<Self>,
    ) {
        let now_ms = Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            let object = dav::repo::get_object(tx, object_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let calendar = dav::repo::get_calendar(tx, object.calendar_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            if calendar.read_only {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let account = dav::repo::get_cal_account(tx, calendar.account_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let server_sends = server_sends_invitations(&account);
            let own = super::caldav::own_address(&account);

            let rid = self.edit_rid_for(object_id);
            let scope = match req.scope {
                Some(CalendarEditScope::This) => EditScope::This,
                Some(CalendarEditScope::Following) => EditScope::Following,
                Some(CalendarEditScope::All) => EditScope::All,
                None => {
                    if rid.is_some() {
                        EditScope::This
                    } else {
                        EditScope::All
                    }
                }
            };

            let del = dav::delete_from_ics(&object.ics, scope, rid, now_ms, false)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            match del {
                dav::DeleteResult::Delete => {
                    dav::repo::enqueue_delete(tx, &object, &calendar, now_ms).map_err(dav_sq)?;
                }
                dav::DeleteResult::Update(ics) => {
                    dav::repo::enqueue_update(tx, &object, &calendar, &ics, now_ms)
                        .map_err(dav_sq)?;
                    dav::repo::materialize_instances(tx, object_id, None).map_err(dav_sq)?;
                }
            }

            if req.notify_attendees && !server_sends {
                let recips = invite_recipients(&object.ics, own.as_deref());
                if !recips.is_empty()
                    && let Ok(cancel_ics) = build_cancel_ics(&object.ics, now_ms, None, None)
                {
                    let from = own.as_deref().unwrap_or(&account.username);
                    let subj = object.summary.as_deref().unwrap_or("Canceled");
                    let json = serde_json::to_string(&recips).unwrap_or_default();
                    let _ = enqueue_itip(
                        tx,
                        account.id,
                        &object.uid,
                        "cancel",
                        &cancel_ics,
                        &json,
                        subj,
                        "",
                        from,
                        now_ms,
                    );
                    let _ =
                        record_queued_mail(tx, &object.uid, &recips, "CANCEL", None, false, now_ms);
                }
            }
            Ok(object.calendar_id)
        });
        match result {
            Ok(calendar_id) => {
                if let Ok(id) = CalendarId::try_from(calendar_id) {
                    self.services
                        .events()
                        .publish(AppEvent::CalendarChanged(id));
                }
                self.calendar_state.close_editor();
                self.sync_calendar_state(cx);
            }
            Err(_) => self.read_failed(cx),
        }
    }

    /// Sends a reminder (`is_reminder = true`) or resends an invitation (`is_reminder = false`)
    /// to selected guests via `cal_itip_queue` + `cal_itip_delivery`.
    pub(super) fn remind_or_resend_guests(
        &mut self,
        object_id: i64,
        emails: &[String],
        message: Option<&str>,
        is_reminder: bool,
        cx: &mut Context<Self>,
    ) {
        if emails.is_empty() {
            return;
        }
        let now_ms = Local::now().timestamp_millis();
        let mail_account_id = self.first_mail_account_id();
        let result = self.services.db().write(|tx| {
            let obj = dav::repo::get_object(tx, object_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let cal = dav::repo::get_calendar(tx, obj.calendar_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let account = dav::repo::get_cal_account(tx, cal.account_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let req_ics = build_request_ics(&obj.ics, now_ms, message)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let from =
                super::caldav::own_address(&account).unwrap_or_else(|| account.username.clone());
            let subj = obj.summary.as_deref().unwrap_or("Invitation");
            let outbox_id = if let Some(acc_id) = mail_account_id {
                Some(enqueue_imip_outbox(
                    tx,
                    acc_id,
                    &from,
                    emails,
                    subj,
                    message.unwrap_or(""),
                    &req_ics,
                    "REQUEST",
                    now_ms,
                )?)
            } else {
                let json = serde_json::to_string(emails).unwrap_or_default();
                let _ = enqueue_itip(
                    tx,
                    account.id,
                    &obj.uid,
                    "request",
                    &req_ics,
                    &json,
                    subj,
                    message.unwrap_or(""),
                    &from,
                    now_ms,
                );
                None
            };
            record_queued_mail(
                tx,
                &obj.uid,
                emails,
                "REQUEST",
                outbox_id,
                is_reminder,
                now_ms,
            )?;
            Ok(obj.calendar_id)
        });
        match result {
            Ok(calendar_id) => {
                let lang = self.state.read(cx).language;
                let who = if emails.len() == 1 {
                    emails[0].clone()
                } else {
                    ferripost_core::i18n::fmt(
                        lang,
                        StringKey::IvGuestsN,
                        &[("n", &emails.len().to_string())],
                    )
                };
                let key = if is_reminder {
                    StringKey::OtReminderSent
                } else {
                    StringKey::OtSentAgain
                };
                let msg = ferripost_core::i18n::fmt(lang, key, &[("who", &who)]);
                self.push_info_toast(msg, now_ms, cx);
                self.hydrate_open_editor(calendar_id, Some(object_id), cx);
            }
            Err(_) => self.read_failed(cx),
        }
    }

    /// Sends an event as read-only information (`METHOD:PUBLISH`) to up to 50 recipients.
    pub(super) fn publish_calendar_event(
        &mut self,
        object_id: i64,
        recipients: &[String],
        message: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let capped: Vec<String> = recipients
            .iter()
            .map(|r| r.trim().to_ascii_lowercase())
            .filter(|r| r.contains('@'))
            .take(50)
            .collect();
        if capped.is_empty() {
            return;
        }
        let Some(mail_account_id) = self.first_mail_account_id() else {
            self.read_failed(cx);
            return;
        };
        let now_ms = Local::now().timestamp_millis();
        let result = self.services.db().write(|tx| {
            let obj = dav::repo::get_object(tx, object_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let cal = dav::repo::get_calendar(tx, obj.calendar_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let account = dav::repo::get_cal_account(tx, cal.account_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let pub_ics = build_publish_ics_with_comment(&obj.ics, now_ms, message)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let from =
                super::caldav::own_address(&account).unwrap_or_else(|| account.username.clone());
            let subj = obj.summary.as_deref().unwrap_or("Event");
            enqueue_imip_outbox(
                tx,
                mail_account_id,
                &from,
                &capped,
                subj,
                message.unwrap_or(""),
                &pub_ics,
                "PUBLISH",
                now_ms,
            )?;
            Ok(())
        });
        match result {
            Ok(()) => {
                let lang = self.state.read(cx).language;
                let who = if capped.len() == 1 {
                    capped[0].clone()
                } else {
                    ferripost_core::i18n::fmt(
                        lang,
                        StringKey::IvGuestsN,
                        &[("n", &capped.len().to_string())],
                    )
                };
                let msg = ferripost_core::i18n::fmt(lang, StringKey::OtInfoSent, &[("who", &who)]);
                self.push_info_toast(msg, now_ms, cx);
            }
            Err(_) => self.read_failed(cx),
        }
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

    fn first_mail_account_id(&self) -> Option<i64> {
        self.accounts.first().map(|a| a.id)
    }
}

/// Drains ready `cal_itip_queue` entries for `cal_account_id` into the mail
/// `outbox` so the outbox sender delivers them over SMTP.
#[allow(dead_code)]
pub fn drain_itip_queue_to_outbox(
    db: &DbHandle,
    cal_account_id: i64,
    mail_account_id: i64,
    now_ms: i64,
) -> usize {
    let Ok(sent) = db.write(|tx| {
        let rows =
            ready_itip_queue(tx, cal_account_id).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut count = 0usize;
        for row in rows {
            let recips: Vec<String> =
                serde_json::from_str(&row.recipients_json).unwrap_or_default();
            if recips.is_empty() {
                let _ = dequeue_itip(tx, row.id);
                continue;
            }
            let method = if row.kind.starts_with("cancel") {
                "CANCEL"
            } else {
                "REQUEST"
            };
            let outbox_id = enqueue_imip_outbox(
                tx,
                mail_account_id,
                &row.from_address,
                &recips,
                &row.subject,
                &row.body,
                &row.ics,
                method,
                now_ms,
            )?;
            let _ = record_queued_mail(
                tx,
                &row.uid,
                &recips,
                method,
                Some(outbox_id),
                false,
                now_ms,
            );
            let _ = dequeue_itip(tx, row.id);
            count += 1;
        }
        Ok(count)
    }) else {
        return 0;
    };
    let _ = DeliveryState::Queued;
    sent
}

#[allow(clippy::too_many_arguments)]
fn enqueue_imip_outbox(
    tx: &rusqlite::Connection,
    mail_account_id: i64,
    from: &str,
    recipients: &[String],
    subject: &str,
    body: &str,
    ics: &str,
    method: &str,
    now_ms: i64,
) -> rusqlite::Result<i64> {
    let payload = serde_json::json!({
        "from": from,
        "to": recipients,
        "cc": [],
        "bcc": [],
        "subject": subject,
        "text": body,
        "html": serde_json::Value::Null,
        "calendar_ics": ics,
        "calendar_method": method,
    });
    let uid = new_uid().unwrap_or_else(|_| format!("itip-{now_ms}@ferripost"));
    let msg_id = format!("<{uid}>");
    repos::enqueue_outbox(tx, mail_account_id, &payload.to_string(), now_ms, &msg_id)
        .map_err(|_| rusqlite::Error::InvalidQuery)
}
