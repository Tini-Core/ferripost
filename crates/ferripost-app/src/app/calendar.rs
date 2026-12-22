//! Calendar navigation and visible-range reads over materialized occurrences,
//! plus event create/update/delete persistence through the `ferripost_dav`
//! calendar repo (optimistic local write + queued CalDAV op).

use crate::calendar_ui::{self as cal, CalendarAction, CalendarInstance, CalendarViewMode};
use crate::shell::Shell;
use chrono::{Local, NaiveDate};
use ferripost_core::{AppError, AppEvent, CalendarId};
use ferripost_dav::calendar::{self as dav, EditScope};
use gpui::{App, Context};
use rusqlite::params;

use super::services::dav_sq;

/// Generates a calendar object UID from OS randomness.
pub(super) fn new_uid() -> Result<String, AppError> {
    use std::io::Read;
    let mut bytes = [0_u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|_| AppError::Unavailable)?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{hex}@ferripost"))
}

/// Converts the editor's form times into the dav crate's time patch.
/// All-day events use `YYYY-MM-DD`; timed events use wall time
/// `YYYY-MM-DDTHH:MM:SS` in the local zone.
pub(super) fn form_patch(
    form: &cal::EventForm,
) -> rusqlite::Result<ferripost_dav::calendar::EventPatch> {
    if cal::validate_form(form).is_some() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let format = |date: NaiveDate, time: &str, all_day: bool| {
        if all_day {
            date.format("%Y-%m-%d").to_string()
        } else {
            format!("{}T{}:00", date.format("%Y-%m-%d"), time)
        }
    };
    let time = ferripost_dav::calendar::EventTimePatch {
        all_day: form.all_day,
        start: format(form.start_date, &form.start_time, form.all_day),
        end: format(
            if form.all_day {
                form.end_date
                    .succ_opt()
                    .ok_or(rusqlite::Error::InvalidQuery)?
            } else {
                form.end_date
            },
            &form.end_time,
            form.all_day,
        ),
        tzid: if form.all_day {
            None
        } else {
            form.tzid.clone()
        },
    };
    Ok(ferripost_dav::calendar::EventPatch {
        summary: Some(form.summary.clone()),
        location: Some(form.location.clone()),
        description: Some(form.description.clone()),
        conference: Some((!form.conference.is_empty()).then(|| form.conference.clone())),
        time: Some(time),
        rrule: Some(
            form.rec_custom
                .clone()
                .or_else(|| cal::build_rrule(&form.rec)),
        ),
        transparency: Some(Some(
            match form.transparency {
                cal::Transparency::Opaque => "OPAQUE",
                cal::Transparency::Transparent => "TRANSPARENT",
            }
            .into(),
        )),
        alarm_minutes: match form.alarm {
            cal::AlarmChoice::Custom => None,
            cal::AlarmChoice::None => Some(None),
            cal::AlarmChoice::AtStart => Some(Some(0)),
            cal::AlarmChoice::Minutes(m) => Some(Some(m)),
        },
        ..Default::default()
    })
}

/// Read the master in its original wall-clock zone. Preserve custom alarms
/// and recurrence rules instead of flattening them into editor presets.
pub(super) fn existing_form(
    object: &dav::CalObjectRow,
    rid: Option<&str>,
) -> Option<cal::EventForm> {
    use ferripost_dav::calendar::{parse_calendar, read_time};
    let root = parse_calendar(&object.ics).ok()?;
    let occurrence;
    let event = if let Some(rid) = rid {
        occurrence = dav::edit::occurrence_component(&root, rid).ok()?;
        &occurrence
    } else {
        dav::split_components(&root, "VEVENT").0?
    };
    let start = read_time(event.prop("DTSTART"), None)?;
    let times = dav::ics::event_times(event, None)?;
    let zone = if start.all_day {
        dav::Zone::utc()
    } else {
        dav::tz::resolve_zone(start.tzid.as_deref())
    };
    let end = zone.utc_to_wall(times.end_utc);
    let end_date: NaiveDate = end.to_date_string().parse().ok()?;
    let (rec, rec_custom) = match cal::parse_rrule(event.prop_value("RRULE")) {
        cal::ParsedRrule::Spec(spec) => (spec, None),
        cal::ParsedRrule::Custom(rule) => (cal::NO_RECURRENCE, Some(rule)),
    };
    Some(cal::EventForm {
        guests: String::new(),
        summary: event.prop_text("SUMMARY").unwrap_or_default(),
        location: event.prop_text("LOCATION").unwrap_or_default(),
        description: event.prop_text("DESCRIPTION").unwrap_or_default(),
        conference: event.prop_value("CONFERENCE").unwrap_or_default().into(),
        all_day: start.all_day,
        start_date: start.wall.to_date_string().parse().ok()?,
        end_date: if start.all_day {
            end_date.pred_opt()?
        } else {
            end_date
        },
        start_time: format!("{:02}:{:02}", start.wall.h, start.wall.mi),
        end_time: format!("{:02}:{:02}", end.h, end.mi),
        tzid: if start.all_day {
            None
        } else {
            start.tzid.clone()
        },
        calendar_id: Some(object.calendar_id),
        rec,
        rec_custom,
        alarm: if object.has_alarm {
            cal::AlarmChoice::Custom
        } else {
            cal::AlarmChoice::None
        },
        transparency: if event.prop_value("TRANSP") == Some("TRANSPARENT") {
            cal::Transparency::Transparent
        } else {
            cal::Transparency::Opaque
        },
    })
}

/// Parse the existing `ATTENDEE` and `ORGANIZER` properties of an event from
/// its stored ICS, so the editor shows the current guests and knows whether
/// the user organizes the event. Returns the attendees and the organizer's
/// email (if any).
fn existing_attendees(
    object: &dav::CalObjectRow,
    rid: Option<&str>,
) -> (Vec<cal::CalendarAttendee>, Option<String>) {
    use ferripost_dav::calendar::parse_calendar;
    let Ok(root) = parse_calendar(&object.ics) else {
        return (Vec::new(), None);
    };
    let occurrence;
    let event = if let Some(rid) = rid {
        let Ok(comp) = dav::edit::occurrence_component(&root, rid) else {
            return (Vec::new(), None);
        };
        occurrence = comp;
        &occurrence
    } else {
        let Some(comp) = dav::split_components(&root, "VEVENT").0 else {
            return (Vec::new(), None);
        };
        comp
    };
    let attendees = dav::ics::read_attendees(event)
        .into_iter()
        .map(|a| cal::CalendarAttendee {
            email: a.email,
            name: a.name,
            role: a.role,
            partstat: a.partstat,
            rsvp: a.rsvp,
        })
        .collect();
    let organizer = event
        .prop_value("ORGANIZER")
        .and_then(ferripost_dav::calendar::mailto_address);
    (attendees, organizer)
}

impl Shell {
    /// Persist a calendar's visibility toggle in SQLite (`calendars.visible`).
    fn persist_calendar_visible(
        &mut self,
        calendar_id: i64,
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            tx.execute(
                "UPDATE calendars SET visible = ?1 WHERE id = ?2",
                params![visible as i64, calendar_id],
            )
        });
        if result.is_err() {
            self.read_failed(cx);
        }
    }

    /// Persist a calendar color override in SQLite (`calendars.color`);
    /// `None` restores the server/default color.
    fn persist_calendar_color(
        &mut self,
        calendar_id: i64,
        color: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            tx.execute(
                "UPDATE calendars SET color = ?1 WHERE id = ?2",
                params![color, calendar_id],
            )
        });
        if result.is_err() {
            self.read_failed(cx);
        }
    }

    /// Map a stored declined row into the view record.
    fn declined_view(row: &ferripost_dav::itip::declined::DeclinedRow) -> cal::DeclinedEvent {
        let pending = match (&row.pending_restore, row.pending_until) {
            (Some(payload), Some(until)) => {
                let partstat = serde_json::from_str::<serde_json::Value>(payload)
                    .ok()
                    .and_then(|v| {
                        v.get("partstat")
                            .and_then(|p| p.as_str())
                            .map(str::to_owned)
                    })
                    .and_then(|p| cal::RsvpPartstat::parse(&p));
                Some(cal::DeclinedPending {
                    partstat,
                    sends_at: until,
                })
            }
            _ => None,
        };
        cal::DeclinedEvent {
            id: row.id,
            uid: row.uid.clone(),
            recurrence_id: (!row.recurrence_id.is_empty()).then(|| row.recurrence_id.clone()),
            summary: row.summary.clone(),
            organizer_email: row.organizer.clone(),
            organizer_name: row.organizer_name.clone(),
            start_utc: row.start_utc,
            end_utc: row.end_utc,
            all_day: row.all_day,
            start_day: row.start_day.as_deref().and_then(|d| d.parse().ok()),
            end_day: row.end_day.as_deref().and_then(|d| d.parse().ok()),
            repeats: row.repeats,
            declined_at: row.declined_at,
            pending,
            restore_error: row.restore_error.clone(),
        }
    }

    /// Read the Declined list rows and push them into the sidebar badge and
    /// the sheet's Declined list.
    pub(crate) fn load_declined(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let now_ms = Local::now().timestamp_millis();
        let read = cx.background_executor().spawn(async move {
            db.read(|conn| {
                ferripost_dav::itip::declined::list_declined(conn, now_ms)
                    .map(|rows| rows.iter().map(Self::declined_view).collect::<Vec<_>>())
                    .map_err(|_| rusqlite::Error::InvalidQuery)
            })
        });
        cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let Ok(declined) = result else {
                    shell.read_failed(cx);
                    return;
                };
                let count = declined.len();
                shell.calendar_sidebar.update(cx, |sidebar, cx| {
                    sidebar.set_declined_count(count, cx);
                });
                shell.calendar_sheet.update(cx, |sheet, cx| {
                    sheet.set_declined(declined, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Handle an action on a Declined-list row (restore/undo/delete).
    pub(crate) fn declined_action(
        &mut self,
        id: i64,
        action: cal::DeclinedAction,
        cx: &mut Context<Self>,
    ) {
        use cal::DeclinedAction as A;
        let now_ms = Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let result = db.write(|tx| match action {
            A::Delete => {
                ferripost_dav::itip::declined::delete_declined(tx, id).map_err(|_| rusqlite::Error::InvalidQuery)
            }
            A::Undo => tx
                .execute(
                    "UPDATE cal_declined SET pending_restore = NULL, pending_until = NULL WHERE id = ?1",
                    [id],
                )
                .map(|_| ())
                .map_err(|_| rusqlite::Error::InvalidQuery),
            A::RestoreNow => {
                // Skip the undo window: clear any held restore and forget the entry.
                ferripost_dav::itip::declined::delete_declined(tx, id)
                    .map_err(|_| rusqlite::Error::InvalidQuery)
            }
            A::Restore(partstat) => {
                // Hold the restore inside its undo window; the background
                // flush tick carries it out when the window elapses.
                let payload = serde_json::json!({ "partstat": partstat.map(|p| p.as_str()) });
                let until = now_ms + ferripost_dav::itip::answers::UNDO_WINDOW_MS;
                ferripost_dav::itip::declined::hold_restore(tx, id, &payload.to_string(), until)
                    .map_err(|_| rusqlite::Error::InvalidQuery)
            }
        });
        match result {
            Ok(_) => {
                self.load_declined(cx);
                self.sync_calendar_state(cx);
            }
            Err(_) => self.read_failed(cx),
        }
    }

    /// Delete every Declined-list entry (the "Empty list" action).
    pub(crate) fn empty_declined(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let result = db.write(|tx| tx.execute("DELETE FROM cal_declined", []).map(|_| ()));
        match result {
            Ok(_) => {
                self.load_declined(cx);
                self.sync_calendar_state(cx);
            }
            Err(_) => self.read_failed(cx),
        }
    }

    pub(crate) fn connect_calendar(&mut self, cx: &mut Context<Self>) {
        self.connect_caldav(cx);
        // Keep the indicator aligned with wall time, even across sleep.
        cx.spawn(async move |shell, cx| {
            loop {
                let ms = 60_000 - Local::now().timestamp_millis().rem_euclid(60_000);
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(ms as u64))
                    .await;
                if shell
                    .update(cx, |shell, cx| {
                        if shell.view(cx) == crate::shell::ShellView::Calendar {
                            shell.calendar_sheet.update(cx, |sheet, cx| {
                                sheet.env.now = Local::now();
                                cx.notify();
                            });
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        for calendar in &self.calendars {
            self.calendar_state
                .set_visible(calendar.id, calendar.visible);
        }
        cx.subscribe(&self.calendar_sheet, |shell, _, _: &CalendarAction, cx| {
            shell.calendar_state.close_editor();
            shell.sync_calendar_state(cx);
        })
        .detach();
        cx.subscribe(&self.calendar_sheet, |shell, _, day: &NaiveDate, cx| {
            shell.calendar_state.show_day(*day);
            shell.sync_calendar_state(cx);
        })
        .detach();
        cx.subscribe(
            &self.calendar_sheet,
            |shell, _, event: &cal::EditorEvent, cx| match event {
                cal::EditorEvent::Create(day, start, end, all_day) => {
                    shell.open_quick_at(*day, *start, *end, *all_day, cx)
                }
                cal::EditorEvent::Save(form, id) => shell.save_calendar_event(form, *id, cx),
                cal::EditorEvent::SaveRequest(req, id) => {
                    shell.save_calendar_event_request(req, *id, cx)
                }
                cal::EditorEvent::Delete(id) => shell.delete_calendar_event(*id, cx),
                cal::EditorEvent::DeleteRequest(id, req) => {
                    shell.delete_calendar_event_request(*id, *req, cx)
                }
                cal::EditorEvent::RemindGuests(id, emails, msg) => {
                    shell.remind_or_resend_guests(*id, emails, msg.as_deref(), true, cx)
                }
                cal::EditorEvent::ResendGuest(id, email) => {
                    shell.remind_or_resend_guests(*id, std::slice::from_ref(email), None, false, cx)
                }
                cal::EditorEvent::PublishEvent(id, recipients, msg) => {
                    shell.publish_calendar_event(*id, recipients, msg.as_deref(), cx)
                }
                cal::EditorEvent::QueryContacts(query) => shell.query_calendar_contacts(query, cx),
                cal::EditorEvent::InlineRsvp(inv_id, partstat) => {
                    shell.inline_rsvp_from_editor(*inv_id, *partstat, cx)
                }
                cal::EditorEvent::OpenInviteSettings => {
                    shell
                        .open_settings_page(crate::settings_ui::rows::SettingsPageId::Calendar, cx);
                }
                cal::EditorEvent::OpenProposalThread(tk) => {
                    shell.open_proposal_thread_from_editor(tk, cx);
                }
                cal::EditorEvent::Open(instance) => shell.open_calendar_editor(instance, cx),
                // QuickCreate "More …": open the full editor with the draft.
                // The popover already cleared itself; the deferred sync drops it.
                cal::EditorEvent::OpenNew(form) => {
                    shell.calendar_state.set_quick(None);
                    let cal_id = form.calendar_id;
                    shell.calendar_state.open_new((**form).clone(), 0);
                    shell.sync_calendar_state(cx);
                    if let Some(cid) = cal_id {
                        let shell_weak = cx.weak_entity();
                        cx.defer(move |cx| {
                            let _ =
                                shell_weak.update(cx, |s, cx| s.hydrate_open_editor(cid, None, cx));
                        });
                    }
                }
            },
        )
        .detach();

        // ── Sidebar wiring: persistence + Declined + refresh ──────────────
        // (The composition root builds the sidebar before the shell can
        // supply these; they are (re)wired here so toggles and colors reach
        // SQLite, not just the in-memory snapshot.)
        let shell_weak = cx.weak_entity();
        self.calendar_sidebar.update(cx, |sidebar, _| {
            sidebar.set_on_toggle_visible({
                let shell = shell_weak.clone();
                move |id, _, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        let visible = !s.calendar_state.is_visible(id);
                        s.calendar_state.set_visible(id, visible);
                        s.persist_calendar_visible(id, visible, cx);
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_pick_color({
                let shell = shell_weak.clone();
                move |id, color, _, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar_state.color_overrides.insert(id, color.clone());
                        s.persist_calendar_color(id, color, cx);
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_open_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar_state.open_declined();
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_close_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar_state.close_declined();
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_refresh({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| s.refresh_calendars_now(cx));
                }
            });
        });

        // ── Sheet wiring: Declined list + show-declined + onboarding ──────
        self.calendar_sheet.update(cx, |sheet, _| {
            sheet.set_on_toggle_show_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| s.toggle_show_declined(cx));
                }
            });
            sheet.set_on_close_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar_state.close_declined();
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sheet.set_on_declined_action({
                let shell = shell_weak.clone();
                move |id, action, _, cx| {
                    let _ = shell.update(cx, |s, cx| s.declined_action(id, action, cx));
                }
            });
            sheet.set_on_empty_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| s.empty_declined(cx));
                }
            });
            sheet.set_on_open_settings({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.open_settings_page(
                            crate::settings_ui::rows::SettingsPageId::Calendar,
                            cx,
                        );
                    });
                }
            });
        });

        // Initial Declined list + account onboarding state.
        self.load_declined(cx);
        let no_account = self
            .services
            .calendar_accounts()
            .is_ok_and(|a| a.is_empty());
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.set_no_account(no_account, cx);
        });

        self.sync_calendar_state(cx);
    }

    /// Toggle the "Show declined" overlay on the grid.
    fn toggle_show_declined(&mut self, cx: &mut Context<Self>) {
        self.calendar_state.show_declined = !self.calendar_state.show_declined;
        let show = self.calendar_state.show_declined;
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.set_show_declined(show, cx);
        });
        self.sync_calendar_state(cx);
    }

    /// Manual refresh from the sidebar footer: reload calendars + events.
    fn refresh_calendars_now(&mut self, cx: &mut Context<Self>) {
        self.reload_calendars(cx);
        self.load_declined(cx);
    }

    /// Runs a calendar shortcut. Returns whether the key was one.
    pub(crate) fn calendar_key(&mut self, key: &str, held: bool, cx: &mut Context<Self>) -> bool {
        // Editor keystrokes belong to its own form, never the stale initial snapshot.
        if self.calendar_state.editor_state.is_some() {
            return true;
        }
        let Some(action) = cal::calendar_key_action(key) else {
            return false;
        };
        // A held key must not create or delete again and again.
        let once = [
            CalendarAction::New,
            CalendarAction::Open,
            CalendarAction::Delete,
        ];
        if held && once.contains(&action) {
            return true;
        }
        match action {
            CalendarAction::Day => self.calendar_state.set_mode(CalendarViewMode::Day),
            CalendarAction::Week => self.calendar_state.set_mode(CalendarViewMode::Week),
            CalendarAction::Month => self.calendar_state.set_mode(CalendarViewMode::Month),
            CalendarAction::Next => self.calendar_state.shift(1),
            CalendarAction::Prev => self.calendar_state.shift(-1),
            CalendarAction::Today => self.calendar_state.go_today(Local::now().date_naive()),
            CalendarAction::New => self.new_event(cx),
            CalendarAction::Open | CalendarAction::Edit => {
                self.open_selected_event(cx);
            }
            CalendarAction::Delete => {
                self.delete_selected_event(cx);
            }
            CalendarAction::Escape => {
                self.calendar_state.escape();
            }
        }
        self.sync_calendar_state(cx);
        true
    }

    /// The currently selected instance, read back from the sheet's events.
    fn selected_instance(&self, cx: &App) -> Option<CalendarInstance> {
        let key = self.calendar_state.selected_key.as_deref()?;
        self.calendar_sheet
            .read(cx)
            .events
            .iter()
            .find(|e| e.key == key)
            .cloned()
    }

    /// Open the selected event in the editor (Enter / `e`).
    fn open_selected_event(&mut self, cx: &mut Context<Self>) {
        let Some(instance) = self.selected_instance(cx) else {
            return;
        };
        self.open_calendar_editor(&instance, cx);
    }

    /// Arm the delete confirmation for the selected event (Backspace/Delete).
    fn delete_selected_event(&mut self, cx: &mut Context<Self>) {
        let Some(instance) = self.selected_instance(cx) else {
            return;
        };
        if instance.read_only {
            return;
        }
        self.calendar_state
            .set_delete_target(Some(cal::DeleteTarget {
                object_id: instance.object_id,
                recurrence_id: instance.recurrence_id.clone(),
                recurring: instance.recurring,
                summary: instance.summary.clone(),
            }));
        self.sync_calendar_state(cx);
    }

    pub(super) fn edit_rid_for(&self, id: i64) -> Option<&str> {
        self.edit_rid(id)
    }

    fn edit_rid(&self, id: i64) -> Option<&str> {
        match &self.calendar_state.editor_state {
            Some(cal::EditorTarget::Existing {
                object_id,
                recurrence_id,
            }) if id == *object_id => recurrence_id.as_deref(),
            _ => None,
        }
    }

    fn open_calendar_editor(&mut self, instance: &CalendarInstance, cx: &mut Context<Self>) {
        let result = self.services.db().read(|conn| {
            let object = ferripost_dav::calendar::repo::get_object(conn, instance.object_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let form = existing_form(&object, instance.recurrence_id.as_deref())
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let (attendees, organizer) =
                existing_attendees(&object, instance.recurrence_id.as_deref());
            // The user organizes the event when its ORGANIZER is one of the
            // account's own addresses (or the event has no organizer yet).
            let organizer_is_me = {
                let calendar =
                    ferripost_dav::calendar::repo::get_calendar(conn, object.calendar_id)
                        .map_err(dav_sq)?
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                let account =
                    ferripost_dav::calendar::repo::get_cal_account(conn, calendar.account_id)
                        .map_err(dav_sq)?
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                let mine: Vec<String> =
                    serde_json::from_str(&account.user_addresses).unwrap_or_default();
                match &organizer {
                    None => true,
                    Some(org) => mine
                        .iter()
                        .any(|a| a.trim_start_matches("mailto:").eq_ignore_ascii_case(org)),
                }
            };
            Ok((form, attendees, organizer_is_me))
        });
        let Ok((form, attendees, organizer_is_me)) = result else {
            self.read_failed(cx);
            return;
        };
        let cal_id = form.calendar_id;
        self.calendar_state
            .open_existing(instance.object_id, instance.recurrence_id.clone());
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.edit_with_attendees(
                form,
                Some(instance),
                instance.read_only,
                attendees,
                organizer_is_me,
                cx,
            )
        });
        if let Some(cid) = cal_id {
            self.hydrate_open_editor(cid, Some(instance.object_id), cx);
        }
        self.sync_calendar_state(cx);
    }

    pub(crate) fn new_event(&mut self, cx: &mut Context<Self>) {
        use chrono::Timelike;
        let today = Local::now().date_naive();
        let anchor = self.calendar_state.anchor_date;
        // On today the new event starts at the next full hour; on any other
        // day it starts at 09:00.
        let (day, start) = if anchor == today {
            let next = cal::next_full_hour(Local::now().naive_local());
            (next.date(), (next.hour() * 60 + next.minute()) as i64)
        } else {
            (anchor, 9 * 60)
        };
        self.create_event_at(day, start, start + 60, false, cx);
    }

    /// Build the draft form for a new event on `day` spanning `start`..`end`
    /// minutes (15-minute snapped, clamped to the day).
    fn build_event_form(
        &self,
        day: NaiveDate,
        start: i64,
        end: i64,
        all_day: bool,
    ) -> Option<cal::EventForm> {
        let calendar = self
            .calendars
            .iter()
            .find(|c| c.holds_events() && !c.read_only)?;
        let time = |minutes: i64| format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60);
        let end = end.max(start + cal::SNAP_MIN).min(1440);
        let end_date = if !all_day && end >= 1440 {
            day.succ_opt().unwrap_or(day)
        } else {
            day
        };
        Some(cal::EventForm {
            guests: String::new(),
            summary: String::new(),
            location: String::new(),
            description: String::new(),
            conference: String::new(),
            all_day,
            start_date: day,
            end_date,
            start_time: time(start),
            end_time: time(end),
            tzid: iana_time_zone::get_timezone().ok(),
            calendar_id: Some(calendar.id),
            rec: cal::NO_RECURRENCE,
            rec_custom: None,
            alarm: cal::AlarmChoice::Minutes(15),
            transparency: cal::Transparency::Opaque,
        })
    }

    /// Open the EventEditor prefilled from an email thread ("Schedule a meeting").
    pub(crate) fn open_meeting_from_thread(
        &mut self,
        summary: String,
        guests: String,
        cx: &mut Context<Self>,
    ) {
        let today = Local::now().date_naive();
        let next_hour = cal::wall_minutes(cal::next_full_hour(Local::now().naive_local()));
        let start = if next_hour >= 24 * 60 {
            23 * 60
        } else {
            next_hour
        };
        let Some(mut form) = self.build_event_form(today, start, start + 60, false) else {
            return;
        };
        form.summary = summary;
        form.guests = guests;
        self.set_view(crate::shell::ShellView::Calendar, cx);
        self.calendar_state.open_new(form, 0);
        self.sync_calendar_state(cx);
    }

    /// Toolbar New / `n` key: open the full editor with a fresh draft.
    fn create_event_at(
        &mut self,
        day: NaiveDate,
        start: i64,
        end: i64,
        all_day: bool,
        cx: &mut Context<Self>,
    ) {
        if self.calendar_state.editor_state.is_some() || self.calendar_state.quick_create.is_some()
        {
            return;
        }
        let Some(form) = self.build_event_form(day, start, end, all_day) else {
            return;
        };
        let cal_id = form.calendar_id;
        self.calendar_state.open_new(form, 0);
        self.sync_calendar_state(cx);
        if let Some(cid) = cal_id {
            let shell_weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = shell_weak.update(cx, |s, cx| s.hydrate_open_editor(cid, None, cx));
            });
        }
    }

    /// Grid click/drag: open the interactive quick-create popover for the slot
    /// (not the full editor); "More …" there opens the editor with the draft.
    /// The sheet update is deferred: this runs inside a grid event emit, and
    /// the sheet is still borrowed there (same pattern as `sync_calendar_state`).
    fn open_quick_at(
        &mut self,
        day: NaiveDate,
        start: i64,
        end: i64,
        all_day: bool,
        cx: &mut Context<Self>,
    ) {
        if self.calendar_state.editor_state.is_some() || self.calendar_state.quick_create.is_some()
        {
            return;
        }
        let Some(form) = self.build_event_form(day, start, end, all_day) else {
            return;
        };
        let midnight = cal::ms_of_local_midnight(day, &Local);
        self.calendar_state.set_quick(Some(cal::QuickSlot {
            start_ms: midnight + start * 60_000,
            end_ms: midnight + end * 60_000,
            all_day,
        }));
        let sheet = self.calendar_sheet.clone();
        cx.defer(move |cx| {
            sheet.update(cx, |sheet, cx| sheet.open_quick(form, cx));
        });
        self.sync_calendar_state(cx);
    }

    /// Persists a calendar event from the editor form: a new event enqueues a
    /// `create` op, an existing one an `update` op. Occurrences are
    /// re-materialized so the event appears immediately.
    ///
    /// Called from the event editor's save action (wired in Wave 5D) and
    /// exercised by the wiring tests.
    pub(crate) fn save_calendar_event(
        &mut self,
        form: &cal::EventForm,
        existing_object_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let Some(calendar_id) = form.calendar_id else {
            self.read_failed(cx);
            return;
        };
        let now_ms = chrono::Local::now().timestamp_millis();

        let db = self.services.db().clone();
        let result = db.write(|tx| {
            let calendar = ferripost_dav::calendar::repo::get_calendar(tx, calendar_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            if calendar.read_only {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let mut patch = form_patch(form)?;
            match existing_object_id {
                None => {
                    let uid = new_uid().map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let ics =
                        ferripost_dav::calendar::edit::create_patched_event(&patch, &uid, now_ms)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let ics = if form.guests.trim().is_empty() {
                        ics
                    } else {
                        let account = dav::repo::get_cal_account(tx, calendar.account_id)
                            .map_err(dav_sq)?
                            .ok_or(rusqlite::Error::InvalidQuery)?;
                        // Server scheduling (auto_schedule) sends the invites
                        // itself; otherwise Ferripost sends iMIP mail as the
                        // account's own address. Attendees are stored either
                        // way, so guest invites work on any account.
                        let organizer = super::caldav::organizer(&account)
                            .or_else(|| super::caldav::own_address(&account));
                        super::caldav::invite(&ics, organizer.as_deref(), &form.guests)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?
                    };
                    let object_id = ferripost_dav::calendar::repo::enqueue_create(
                        tx, &calendar, &uid, &ics, now_ms,
                    )
                    .map_err(dav_sq)?;
                    ferripost_dav::calendar::repo::materialize_instances(tx, object_id, None)
                        .map_err(dav_sq)?;
                    Ok(object_id)
                }
                Some(object_id) => {
                    let object = ferripost_dav::calendar::repo::get_object(tx, object_id)
                        .map_err(dav_sq)?
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                    if object.calendar_id != calendar_id {
                        return Err(rusqlite::Error::InvalidQuery);
                    }
                    let rid = self.edit_rid(object_id);
                    let original =
                        existing_form(&object, rid).ok_or(rusqlite::Error::InvalidQuery)?;
                    // Rewriting DTSTART/DTEND or RRULE on a title-only edit
                    // would discard recurrence overrides and second precision.
                    if original.start_date == form.start_date
                        && original.end_date == form.end_date
                        && original.start_time == form.start_time
                        && original.end_time == form.end_time
                        && original.all_day == form.all_day
                    {
                        patch.time = None;
                    }
                    if form.rec_custom.is_some() || original.rec == form.rec {
                        patch.rrule = None;
                    }
                    // The form carries the event's zone (from `existing_form`);
                    // keep the stored zone unless the user picked another one.
                    if let Some(time) = &mut patch.time
                        && form.tzid == original.tzid
                    {
                        time.tzid.clone_from(&object.tzid);
                    }
                    let args = ferripost_dav::calendar::UpdateArgs {
                        scope: if rid.is_some() {
                            EditScope::This
                        } else {
                            EditScope::All
                        },
                        recurrence_id: rid.map(str::to_owned),
                        patch,
                    };
                    let uid = new_uid().map_err(|_| rusqlite::Error::InvalidQuery)?;
                    let updated =
                        ferripost_dav::calendar::update_ics(&object.ics, &args, now_ms, &uid)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?;
                    ferripost_dav::calendar::repo::enqueue_update(
                        tx,
                        &object,
                        &calendar,
                        &updated.ics,
                        now_ms,
                    )
                    .map_err(dav_sq)?;
                    ferripost_dav::calendar::repo::materialize_instances(tx, object_id, None)
                        .map_err(dav_sq)?;
                    Ok(object_id)
                }
            }
        });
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

    /// Deletes a calendar event: enqueues the `delete` op (a never-uploaded
    /// create vanishes without a trace) and refreshes the views.
    ///
    /// Called from the event editor's delete action (wired in Wave 5D) and
    /// exercised by the wiring tests.
    pub(crate) fn delete_calendar_event(&mut self, object_id: i64, cx: &mut Context<Self>) {
        let now_ms = chrono::Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            let object = ferripost_dav::calendar::repo::get_object(tx, object_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let calendar = ferripost_dav::calendar::repo::get_calendar(tx, object.calendar_id)
                .map_err(dav_sq)?
                .ok_or(rusqlite::Error::InvalidQuery)?;
            if calendar.read_only {
                return Err(rusqlite::Error::InvalidQuery);
            }
            if let Some(rid) = self.edit_rid(object_id) {
                let dav::DeleteResult::Update(ics) =
                    dav::delete_from_ics(&object.ics, EditScope::This, Some(rid), now_ms, false)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?
                else {
                    // A stale occurrence must never authorize deleting the series.
                    return Err(rusqlite::Error::InvalidQuery);
                };
                dav::repo::enqueue_update(tx, &object, &calendar, &ics, now_ms).map_err(dav_sq)?;
                dav::repo::materialize_instances(tx, object_id, None).map_err(dav_sq)?;
            } else {
                dav::repo::enqueue_delete(tx, &object, &calendar, now_ms).map_err(dav_sq)?;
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
                self.calendar_state.delete_target = None;
                self.sync_calendar_state(cx);
            }
            Err(_) => {
                self.read_failed(cx);
            }
        }
    }

    pub(crate) fn reload_calendars(&mut self, cx: &mut Context<Self>) {
        let (Ok(calendars), Ok(names)) = (
            self.services.calendar_summaries(),
            self.services.calendar_accounts(),
        ) else {
            self.read_failed(cx);
            return;
        };
        for calendar in &calendars {
            if !self.calendars.iter().any(|c| c.id == calendar.id) {
                self.calendar_state
                    .set_visible(calendar.id, calendar.visible);
            }
        }
        self.settings.update(cx, |v, cx| {
            v.calendar_accounts.clone_from(&names);
            cx.notify();
        });
        let no_account = names.is_empty();
        self.calendars = calendars;
        self.calendar_sidebar.update(cx, |sidebar, _| {
            sidebar.calendars.clone_from(&self.calendars);
            sidebar.account_names = names;
        });
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.refresh_calendars(&self.calendars);
            sheet.set_no_account(no_account, cx);
        });
        self.load_declined(cx);
        self.sync_calendar_state(cx);
    }

    pub(crate) fn load_calendar(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let state = self.calendar_state.clone();
        let (first, last) = cal::visible_range(state.mode, state.anchor_date);
        let start = cal::ms_of_local_midnight(first, &Local);
        let end = cal::ms_of_local_midnight(last, &Local);
        let (today, after_tomorrow) = cal::agenda_range(Local::now().date_naive());
        // "Show declined" overlays declined instances (dashed/struck) on the grid.
        let status_filter = if state.show_declined {
            "coalesce(i.status, '') NOT IN ('CANCELLED')"
        } else {
            "coalesce(i.status, '') NOT IN ('CANCELLED', 'DECLINED')"
        };
        let read = cx.background_executor().spawn(async move {
            db.read(|conn| {
                let mut stmt = conn.prepare(&format!(
                    "SELECT i.object_id, i.calendar_id, i.recurrence_id, i.start_utc, i.end_utc,
                            i.all_day, i.start_day, i.end_day, i.summary, i.location, i.status,
                            o.has_rrule, i.is_override, o.pending_op IS NOT NULL, c.read_only
                     FROM cal_instances i JOIN cal_objects o ON o.id=i.object_id
                     JOIN calendars c ON c.id=i.calendar_id
                     WHERE ((i.start_utc < ?2 AND i.end_utc > ?1) OR (i.start_utc < ?4 AND i.end_utc > ?3))
                       AND {status_filter}
                     ORDER BY i.start_utc"
                ))?;
                stmt.query_map([start, end, today, after_tomorrow], |r| {
                    let object_id = r.get(0)?;
                    let recurrence_id: Option<String> = r.get(2)?;
                    let day = |i: usize| -> rusqlite::Result<Option<NaiveDate>> {
                        Ok(r.get::<_,Option<String>>(i)?.and_then(|date| date.parse().ok()))
                    };
                    Ok(CalendarInstance {
                        key: CalendarInstance::instance_key(object_id, recurrence_id.as_deref()),
                        object_id, calendar_id: r.get(1)?, recurrence_id,
                        start_utc: r.get(3)?, end_utc: r.get(4)?, all_day: r.get(5)?,
                        start_day: day(6)?, end_day: day(7)?, summary: r.get::<_,Option<String>>(8)?.unwrap_or_default(),
                        location: r.get(9)?, status: r.get(10)?, recurring: r.get(11)?, is_override: r.get(12)?,
                        pending: r.get(13)?, read_only: r.get(14)?,
                    })
                })?.collect::<Result<Vec<_>, _>>()
            })
        });
        self.calendar_task = Some(cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let Ok(mut events) = result else {
                    shell.read_failed(cx);
                    return;
                };
                events.retain(|e| state.is_visible(e.calendar_id));
                shell.refresh_rail_agenda(cx);
                shell.calendar_sheet.update(cx, |sheet, cx| {
                    sheet.events = events;
                    cx.notify();
                });
                cx.notify();
            });
        }));
    }
}
