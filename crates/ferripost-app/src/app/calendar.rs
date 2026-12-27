//! Calendar navigation and visible-range reads over materialized occurrences,
//! plus event create/update/delete persistence through the `ferripost_dav`
//! calendar repo (optimistic local write + queued CalDAV op).

use crate::calendar_ui::{self as cal, CalendarAction, CalendarInstance, CalendarViewMode};
use crate::shell::Shell;
use chrono::{Local, NaiveDate};
use ferripost_core::AppError;
use ferripost_core::i18n::StringKey;
use ferripost_dav::calendar::{self as dav, EditScope};
use ferripost_db::DbError;
use gpui::{App, Context};
use rusqlite::params;

use super::calendar_instances;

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
) -> Result<ferripost_dav::calendar::EventPatch, DbError> {
    if cal::validate_form(form).is_some() {
        return Err(DbError::InvalidInput("event form"));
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
                    .ok_or(DbError::InvalidInput("end date"))?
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
    // An occurrence shows the rule of its series.
    let rule = dav::split_components(&root, "VEVENT")
        .0
        .and_then(|master| master.prop_value("RRULE"));
    let (rec, rec_custom) = match cal::parse_rrule(rule) {
        cal::ParsedRrule::Spec(spec) => (spec, None),
        cal::ParsedRrule::Custom(rule) => (cal::NO_RECURRENCE, Some(rule)),
    };
    let text = dav::edit::read_place_notes_call(event);
    Some(cal::EventForm {
        summary: event.prop_text("SUMMARY").unwrap_or_default(),
        location: text.location.unwrap_or_default(),
        description: text.description.unwrap_or_default(),
        conference: text.call.unwrap_or_default(),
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
        alarm: cal::alarm_choice_of(&dav::ics::read_alarms(event)),
        transparency: if event.prop_value("TRANSP") == Some("TRANSPARENT") {
            cal::Transparency::Transparent
        } else {
            cal::Transparency::Opaque
        },
    })
}

/// What the save of an existing event changes. `rid` is the occurrence that
/// was open.
pub(super) fn edit_patch(
    object: &dav::CalObjectRow,
    rid: Option<&str>,
    scope: EditScope,
    form: &cal::EventForm,
) -> Result<dav::EventPatch, DbError> {
    let original = existing_form(object, rid).ok_or(DbError::InvalidInput("stored event"))?;
    let mut form = form.clone();
    let times = |form: &cal::EventForm| {
        (
            form.all_day,
            form.start_date,
            form.end_date,
            form.start_time.clone(),
            form.end_time.clone(),
            form.tzid.clone(),
        )
    };
    let moved = times(&original) != times(&form);
    // The whole series moves as far as the open occurrence did. It must not
    // start at that occurrence.
    if moved
        && scope == EditScope::All
        && rid.is_some()
        && let Some(series) = existing_form(object, None)
    {
        form = cal::moved_series(&series, &original, form);
    }
    let mut patch = form_patch(&form)?;
    // Rewriting unchanged times or rules would discard overrides and second
    // precision.
    if !moved {
        patch.time = None;
    }
    let same_rule = original.rec == form.rec && original.rec_custom == form.rec_custom;
    if same_rule || scope == EditScope::This {
        patch.rrule = None;
    }
    if original.alarm == form.alarm {
        patch.alarm_minutes = None;
    }
    if let Some(time) = &mut patch.time
        && form.tzid == original.tzid
    {
        time.tzid.clone_from(&object.tzid);
    }
    Ok(patch)
}

/// Parse the existing `ATTENDEE` and `ORGANIZER` properties of an event from
/// its stored ICS, so the editor shows the current guests and knows whether
/// the user organizes the event. Returns the attendees and the organizer's
/// email (if any).
pub(super) fn existing_attendees(
    object: &dav::CalObjectRow,
    rid: Option<&str>,
) -> (Vec<cal::CalendarAttendee>, Option<cal::ContactSuggestion>) {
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
    let organizer = event.prop("ORGANIZER").and_then(|prop| {
        Some(cal::ContactSuggestion {
            email: dav::mailto_address(&prop.value)?,
            name: prop
                .param("CN")
                .map(str::to_owned)
                .filter(|name| !name.is_empty()),
        })
    });
    (attendees, organizer)
}

/// The calendars and what their view shows.
pub(crate) struct CalendarDesk {
    pub(super) list: Vec<crate::calendar_ui::CalendarSummary>,
    pub(crate) view: crate::calendar_ui::CalendarState,
    load: Option<gpui::Task<()>>,
    /// Waits for answers to invitations that are due.
    pub(super) held_answers: Option<gpui::Task<()>>,
    /// Watches which calendar the open event editor has chosen.
    pub(super) _edited: Option<gpui::Subscription>,
}

impl CalendarDesk {
    pub(crate) fn new(
        list: Vec<crate::calendar_ui::CalendarSummary>,
        view: crate::calendar_ui::CalendarState,
    ) -> Self {
        Self {
            list,
            view,
            load: None,
            held_answers: None,
            _edited: None,
        }
    }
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
        let result = db.write_err(|tx| {
            dav::repo::set_calendar_visible(tx, calendar_id, visible)
                .map_err(|_| ferripost_core::AppError::Unavailable)
        });
        if result.is_err() {
            self.save_failed(cx);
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
            Ok(tx.execute(
                "UPDATE calendars SET color = ?1 WHERE id = ?2",
                params![color, calendar_id],
            )?)
        });
        if result.is_err() {
            self.save_failed(cx);
        }
    }

    /// Map a stored declined row into the view record.
    fn declined_view(row: &ferripost_dav::itip::declined::DeclinedRow) -> cal::DeclinedEvent {
        let pending = ferripost_dav::itip::held_restore(row).map(|(restore, sends_at)| {
            cal::DeclinedPending {
                partstat: restore.partstat,
                sends_at,
            }
        });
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
        // Reading the list also drops entries that are long over.
        let read = cx.background_executor().spawn(async move {
            db.write(|tx| {
                let rows = ferripost_dav::itip::list_declined(tx, now_ms)?;
                Ok(rows.iter().map(Self::declined_view).collect::<Vec<_>>())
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

    /// Delete every Declined-list entry (the "Empty list" action).
    pub(crate) fn empty_declined(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let result = db.write(|tx| Ok(tx.execute("DELETE FROM cal_declined", []).map(|_| ())?));
        match result {
            Ok(_) => {
                self.load_declined(cx);
                self.sync_calendar_state(cx);
            }
            Err(_) => self.save_failed(cx),
        }
    }

    pub(crate) fn connect_calendar(&mut self, cx: &mut Context<Self>) {
        self.connect_caldav(cx);
        self.watch_held_answers(cx);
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
        for calendar in &self.calendar.list {
            self.calendar
                .view
                .set_visible(calendar.id, calendar.visible);
        }
        cx.subscribe(&self.calendar_sheet, |shell, _, _: &CalendarAction, cx| {
            shell.calendar.view.close_editor();
            shell.sync_calendar_state(cx);
        })
        .detach();
        cx.subscribe(&self.calendar_sheet, |shell, _, day: &NaiveDate, cx| {
            shell.calendar.view.show_day(*day);
            shell.sync_calendar_state(cx);
        })
        .detach();
        cx.subscribe(
            &self.calendar_sheet,
            |shell, _, event: &cal::EditorEvent, cx| match event {
                cal::EditorEvent::Create(day, start, end, all_day) => {
                    shell.open_quick_at(*day, *start, *end, *all_day, cx)
                }
                cal::EditorEvent::SaveRequest(req, id) => {
                    shell.save_calendar_event_request(req, *id, cx)
                }
                cal::EditorEvent::DeleteRequest(id, req) => {
                    shell.delete_calendar_event_request(*id, req.clone(), cx)
                }
                cal::EditorEvent::DeleteTarget(scope) => shell.delete_target(*scope, cx),
                cal::EditorEvent::ToggleDeleteNotify => {
                    if let Some(target) = &mut shell.calendar.view.delete_target {
                        target.notify = !target.notify;
                    }
                    shell.sync_calendar_state(cx);
                }
                cal::EditorEvent::CancelDelete => {
                    shell.calendar.view.delete_target = None;
                    shell.sync_calendar_state(cx);
                }
                cal::EditorEvent::RemindGuests(id, emails, msg) => {
                    shell.remind_guests(*id, emails, msg.as_deref(), cx)
                }
                cal::EditorEvent::ResendGuest(id, email) => shell.resend_invitation(*id, email, cx),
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
                    shell.calendar.view.set_quick(None);
                    let cal_id = form.calendar_id;
                    shell.calendar.view.open_new((**form).clone(), 0);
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
                        let visible = !s.calendar.view.is_visible(id);
                        s.calendar.view.set_visible(id, visible);
                        s.persist_calendar_visible(id, visible, cx);
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_pick_color({
                let shell = shell_weak.clone();
                move |id, color, _, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar.view.color_overrides.insert(id, color.clone());
                        s.persist_calendar_color(id, color, cx);
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_open_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar.view.open_declined();
                        s.sync_calendar_state(cx);
                    });
                }
            });
            sidebar.set_on_close_declined({
                let shell = shell_weak.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |s, cx| {
                        s.calendar.view.close_declined();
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
                        s.calendar.view.close_declined();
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
        self.calendar.view.show_declined = !self.calendar.view.show_declined;
        let show = self.calendar.view.show_declined;
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.set_show_declined(show, cx);
        });
        self.sync_calendar_state(cx);
    }

    /// Manual refresh from the sidebar footer: reload calendars + events.
    fn refresh_calendars_now(&mut self, cx: &mut Context<Self>) {
        self.services.calendar_sync.request();
        self.reload_calendars(cx);
        self.load_declined(cx);
    }

    /// Runs a calendar shortcut. Returns whether the key was one.
    pub(crate) fn calendar_key(&mut self, key: &str, held: bool, cx: &mut Context<Self>) -> bool {
        // Editor keystrokes belong to its own form, never the stale initial snapshot.
        if self.calendar.view.editor_state.is_some() {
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
            CalendarAction::Day => self.calendar.view.set_mode(CalendarViewMode::Day),
            CalendarAction::Week => self.calendar.view.set_mode(CalendarViewMode::Week),
            CalendarAction::Month => self.calendar.view.set_mode(CalendarViewMode::Month),
            CalendarAction::Next => self.calendar.view.shift(1),
            CalendarAction::Prev => self.calendar.view.shift(-1),
            CalendarAction::Today => self.calendar.view.go_today(Local::now().date_naive()),
            CalendarAction::New => self.new_event(cx),
            CalendarAction::Open | CalendarAction::Edit => {
                self.open_selected_event(cx);
            }
            CalendarAction::Delete => {
                self.delete_selected_event(cx);
            }
            CalendarAction::Escape => {
                self.calendar.view.escape();
            }
        }
        self.sync_calendar_state(cx);
        true
    }

    /// The currently selected instance, read back from the sheet's events.
    fn selected_instance(&self, cx: &App) -> Option<CalendarInstance> {
        let key = self.calendar.view.selected_key.as_deref()?;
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
        // Otherwise the guests would not hear of it.
        let Ok(guests) = self.guests_to_tell(instance.object_id) else {
            self.read_failed(cx);
            return;
        };
        self.calendar
            .view
            .set_delete_target(Some(cal::DeleteTarget {
                object_id: instance.object_id,
                recurrence_id: instance.recurrence_id.clone(),
                recurring: instance.recurring,
                summary: instance.summary.clone(),
                guests,
                notify: true,
            }));
        self.sync_calendar_state(cx);
    }

    pub(super) fn edit_rid(&self, id: i64) -> Option<&str> {
        match &self.calendar.view.editor_state {
            Some(cal::EditorTarget::Existing {
                object_id,
                recurrence_id,
            }) if id == *object_id => recurrence_id.as_deref(),
            _ => None,
        }
    }

    pub(super) fn open_calendar_editor(
        &mut self,
        instance: &CalendarInstance,
        cx: &mut Context<Self>,
    ) {
        let result = self.services.db().read(|conn| {
            let object = ferripost_dav::calendar::repo::get_object(conn, instance.object_id)?
                .ok_or(DbError::NotFound("event"))?;
            let form = existing_form(&object, instance.recurrence_id.as_deref())
                .ok_or(DbError::InvalidInput("stored event"))?;
            let (attendees, organizer) =
                existing_attendees(&object, instance.recurrence_id.as_deref());
            // An event without an organizer is the user's own.
            let organizer_is_me = match &organizer {
                None => true,
                Some(organizer) => {
                    ferripost_dav::itip::my_addresses(conn)?.contains(&organizer.email)
                }
            };
            Ok((form, attendees, organizer, organizer_is_me))
        });
        let Ok((form, attendees, organizer, organizer_is_me)) = result else {
            self.read_failed(cx);
            return;
        };
        let cal_id = form.calendar_id;
        self.calendar
            .view
            .open_existing(instance.object_id, instance.recurrence_id.clone());
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.edit_with_attendees(
                form,
                Some(instance),
                instance.read_only,
                attendees,
                organizer_is_me,
                cx,
            );
            if let Some(editor) = sheet.editor() {
                editor.update(cx, |editor, cx| editor.set_organizer(organizer, cx));
            }
        });
        if let Some(cid) = cal_id {
            self.hydrate_open_editor(cid, Some(instance.object_id), cx);
        }
        self.sync_calendar_state(cx);
    }

    pub(crate) fn new_event(&mut self, cx: &mut Context<Self>) {
        use chrono::Timelike;
        let today = Local::now().date_naive();
        let anchor = self.calendar.view.anchor_date;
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
            .calendar
            .list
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

    /// Opens the editor for a meeting with the people of a mail thread.
    /// Nothing is saved or sent until the user saves.
    pub(crate) fn open_meeting_from_thread(&mut self, thread_key: &str, cx: &mut Context<Self>) {
        let draft = self
            .services
            .db()
            .read(|conn| Ok(ferripost_dav::itip::meeting_from_thread(conn, thread_key)?));
        let draft = match draft {
            Ok(Some(draft)) => draft,
            Ok(None) => return,
            Err(error) => {
                self.toast_error(StringKey::OtScheduleFailed, &error, cx);
                return;
            }
        };
        let slot = cal::next_full_hour(Local::now().naive_local());
        let start = cal::wall_minutes(slot);
        let Some(mut form) = self.build_event_form(slot.date(), start, start + 60, false) else {
            self.toast_key(StringKey::CvNoCalendars, cx);
            return;
        };
        form.summary = draft.summary;
        form.calendar_id = draft.calendar_id.or(form.calendar_id);
        let calendar_id = form.calendar_id;
        let guests = draft
            .guests
            .into_iter()
            .map(|guest| cal::CalendarAttendee::new(guest.email, guest.name))
            .collect();
        self.set_view(crate::shell::ShellView::Calendar, cx);
        self.calendar.view.show_day(slot.date());
        self.calendar.view.open_new(form.clone(), 0);
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.edit_with_attendees(form, None, false, guests, true, cx);
            if let Some(editor) = sheet.editor() {
                editor.update(cx, |editor, cx| editor.set_from_thread(cx));
            }
        });
        if let Some(id) = calendar_id {
            self.hydrate_open_editor(id, None, cx);
        }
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
        if self.calendar.view.editor_state.is_some() || self.calendar.view.quick_create.is_some() {
            return;
        }
        let Some(form) = self.build_event_form(day, start, end, all_day) else {
            self.toast_key(StringKey::CvNoWritable, cx);
            return;
        };
        let cal_id = form.calendar_id;
        self.calendar.view.open_new(form, 0);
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
        if self.calendar.view.editor_state.is_some() || self.calendar.view.quick_create.is_some() {
            return;
        }
        let Some(form) = self.build_event_form(day, start, end, all_day) else {
            return;
        };
        let midnight = cal::ms_of_local_midnight(day, &Local);
        self.calendar.view.set_quick(Some(cal::QuickSlot {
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

    pub(crate) fn reload_calendars(&mut self, cx: &mut Context<Self>) {
        let (Ok(calendars), Ok(names)) = (
            self.services.calendar_summaries(),
            self.services.calendar_accounts(),
        ) else {
            self.read_failed(cx);
            return;
        };
        for calendar in &calendars {
            if !self.calendar.list.iter().any(|c| c.id == calendar.id) {
                self.calendar
                    .view
                    .set_visible(calendar.id, calendar.visible);
            }
        }
        self.settings.update(cx, |v, cx| {
            v.calendar_accounts.clone_from(&names);
            cx.notify();
        });
        let no_account = names.is_empty();
        self.calendar.list = calendars;
        self.calendar_sidebar.update(cx, |sidebar, _| {
            sidebar.calendars.clone_from(&self.calendar.list);
            sidebar.account_names = names;
        });
        self.calendar_sheet.update(cx, |sheet, cx| {
            sheet.refresh_calendars(&self.calendar.list);
            sheet.set_no_account(no_account, cx);
        });
        self.load_declined(cx);
        self.sync_calendar_state(cx);
    }

    pub(crate) fn load_calendar(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let state = self.calendar.view.clone();
        let (first, last) = cal::visible_range(state.mode, state.anchor_date);
        let start = cal::ms_of_local_midnight(first, &Local);
        let end = cal::ms_of_local_midnight(last, &Local);
        let (today, after_tomorrow) = cal::agenda_range(Local::now().date_naive());
        let with_declined = state.show_declined;
        let read = cx.background_executor().spawn(async move {
            db.read(|conn| {
                Ok(calendar_instances::in_ranges(
                    conn,
                    (start, end),
                    (today, after_tomorrow),
                    with_declined,
                )?)
            })
        });
        self.calendar.load = Some(cx.spawn(async move |shell, cx| {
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
