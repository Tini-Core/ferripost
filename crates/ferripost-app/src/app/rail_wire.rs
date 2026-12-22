//! Live wiring of Ferris rail, its agenda, the toast host and the top bar's
//! AI status (tasks 2 + 3 of the shell chrome wave).
//!
//! * [`Shell::connect_rail`] populates [`FerrisRailData`] from the DB (saved
//!   drafts + the live compose buffer, open tasks, waiting follow-ups, the
//!   account voice note, the live Ferris pose) and wires every rail and agenda
//!   callback. Refreshes run at startup and on `MessageChanged`,
//!   `FolderChanged`, `CalendarChanged`, `CalendarsRefreshed`,
//!   `AccountChanged`, `OutboxChanged` and compose/draft mutations.
//! * The agenda entity stays the shell's `rail_agenda` (owned by
//!   `app/calendar.rs`'s loader); [`Shell::sync_rail_agenda`] reconciles it
//!   into the rail's interior slot and re-attaches the callbacks whenever
//!   the loader replaced the entity, and [`Shell::refresh_rail_agenda`]
//!   refreshes its data in place — with real join links extracted from the
//!   event's CONFERENCE/URL/LOCATION/DESCRIPTION.
//! * [`Shell::connect_toasts`] runs the toast ticker: the undo-send
//!   countdown lives as a `ToastKind::Countdown` in the queue ("Send now" /
//!   "Undo" with live seconds), info/action toasts expire after
//!   [`INFO_TOAST_MS`], and the host's button callbacks run through
//!   [`Shell::toast_primary`]/[`Shell::toast_secondary`]/[`Shell::toast_dismiss`].
//! * [`Shell::connect_ai_status`] wires the top bar's AI status: `local_only`
//!   from the settings table and an honest health probe of the configured
//!   profiles (HTTPS, or plain HTTP to loopback hosts only; no probe result,
//!   no green dot).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ferripost_core::AppEvent;
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_db::DbError;
use ferripost_db::repos;
use gpui::{Context, Entity};

use crate::calendar_ui::{CalendarInstance, RailAgenda};
use crate::chrome::pane_frame::PaneId;
use crate::chrome::swap_to_done;
use crate::chrome::toast::{Countdown, Toast, ToastAction, ToastKind};
use crate::composer::ComposerPhase;
use crate::lists::WaitingRow;
use crate::reader::{
    FerrisPose, FerrisRailData, FerrisStatus, RailDraft, RailTask, RailWaiting, rail_ferris_pose,
};
use crate::shell::{Shell, ShellView};

/// The toast id of the undo-send countdown (1 and 2 are the read-failed and
/// dictation toasts; only one send can be pending at a time).
const UNDO_TOAST_ID: u64 = 3;
/// The toast ticker's period — fine enough for live countdown seconds.
const TOAST_TICK_MS: u64 = 250;

/// `draftExcerptOf`: the second non-empty line (after the greeting),
/// otherwise the first line.
fn draft_excerpt_of(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    lines
        .iter()
        .filter(|line| !line.trim().is_empty())
        .nth(1)
        .copied()
        .or_else(|| lines.first().copied())
        .unwrap_or("")
        .to_owned()
}

/// The composer mode string `railFerrisPose` expects.
fn compose_mode(phase: ComposerPhase) -> &'static str {
    match phase {
        ComposerPhase::Listening => "listening",
        ComposerPhase::Transcribing => "transcribing",
        ComposerPhase::Drafting => "drafting",
        _ => "idle",
    }
}

/// One waiting follow-up joined with its sent message.
struct WaitingHit {
    message_id: i64,
    to_addr: String,
    subject: Option<String>,
    days_waiting: u32,
    nudged_today: bool,
}

/// The first recipient address of a `to_json` column (JSON `[{name, address}]`).
fn first_recipient(to_json: Option<String>) -> String {
    let Some(raw) = to_json else {
        return String::new();
    };
    let Ok(serde_json::Value::Array(rows)) = serde_json::from_str(&raw) else {
        return String::new();
    };
    rows.first()
        .and_then(|row| row.get("address"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// The HTTPS URL regex for the LOCATION/DESCRIPTION join-link fallback.
fn url_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"https://[^\s<>"'\])]+"#).expect("valid url regex"))
}

/// The address "Join" opens for an event: the conference URL of its
/// VEVENT — RFC 7986 CONFERENCE or URL first (`ferripost_dav`'s HTTPS-only
/// extraction), then an HTTPS address in LOCATION or DESCRIPTION. Anything
/// that is not a valid HTTPS address is never returned.
fn join_link_of(ics: &str, recurrence_id: Option<&str>) -> Option<String> {
    let root = ferripost_dav::calendar::parse_calendar(ics).ok()?;
    let vevents: Vec<&ferripost_dav::calendar::Component> = root.children_named("VEVENT").collect();
    let comp = recurrence_id
        .and_then(|rid| {
            vevents
                .iter()
                .find(|comp| {
                    comp.prop_value("RECURRENCE-ID")
                        .is_some_and(|value| value == rid)
                })
                .copied()
        })
        .or_else(|| vevents.first().copied())?;
    if let Some(url) = ferripost_dav::calendar::reminders::extract_join_url(comp) {
        return Some(url);
    }
    for prop in ["LOCATION", "DESCRIPTION"] {
        let Some(text) = comp.prop_value(prop) else {
            continue;
        };
        for found in url_regex().find_iter(text) {
            let candidate = found.as_str().trim_end_matches(['.', ',', ';', ':']);
            if let Some(safe) = ferripost_dav::calendar::https_address(candidate) {
                return Some(safe);
            }
        }
    }
    None
}

/// `SystemTime` → milliseconds on the UNIX epoch (the toast clock).
fn epoch_ms(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Whose style Ferris writes in, with what is known about it.
fn voice_note(account: &str, style: Option<&ferripost_ai::drafts::StyleProfile>) -> String {
    let known = style.map(|style| {
        let mut parts: Vec<String> = style.style_notes.iter().take(2).cloned().collect();
        let languages = &style.languages[..style.languages.len().min(2)];
        parts.push(languages.join("/"));
        parts.retain(|part| !part.is_empty());
        parts.join(" · ")
    });
    match known {
        Some(known) if !known.is_empty() => format!("{account} — {known}"),
        _ => account.to_owned(),
    }
}

impl Shell {
    /// Wires Ferris rail and its agenda: callbacks, the initial data load
    /// and the live-refresh subscription.
    pub(crate) fn connect_rail(&mut self, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        self.ferris_rail.update(cx, |rail, _| {
            rail.set_on_toggle({
                let shell = shell.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.collapse_pane(PaneId::Rail, cx));
                }
            });
            rail.set_on_review_draft({
                let shell = shell.clone();
                move |index, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.review_rail_draft(index, cx));
                }
            });
            rail.set_on_delete_draft({
                let shell = shell.clone();
                move |index, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.delete_rail_draft(index, cx));
                }
            });
            rail.set_on_complete_task({
                let shell = shell.clone();
                move |id, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.complete_rail_task(id, cx));
                }
            });
            rail.set_on_nudge({
                let shell = shell.clone();
                move |index, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.nudge_rail_waiting(index, cx));
                }
            });
            rail.set_on_open_tasks({
                let shell = shell.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.set_view(ShellView::Tasks, cx));
                }
            });
            rail.set_on_open_waiting({
                let shell = shell.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.set_view(ShellView::Waiting, cx));
                }
            });
        });
        let agenda = self.rail_agenda.clone();
        self.wire_agenda_callbacks(&agenda, cx);
        self.refresh_rail(cx);
        self.refresh_rail_agenda(cx);

        // Live refresh on the domain events (a second subscriber beside
        // shell_wiring's own — the bus is a broadcast).
        let mut events = self.services.events().subscribe();
        self.rail_task = Some(cx.spawn(async move |shell, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.refresh_rail(cx);
                            shell.refresh_rail_agenda(cx);
                        });
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                let _ = shell.update(cx, |shell, cx| match event {
                    AppEvent::MessageChanged(_)
                    | AppEvent::AnnotationsChanged
                    | AppEvent::FolderChanged(_)
                    | AppEvent::CalendarChanged(_)
                    | AppEvent::CalendarsRefreshed
                    | AppEvent::AccountChanged(_)
                    | AppEvent::OutboxChanged => {
                        shell.refresh_rail(cx);
                        shell.refresh_rail_agenda(cx);
                    }
                    AppEvent::SettingsChanged(_) => shell.refresh_ai_status(cx),
                    _ => {}
                });
            }
        }));

        // Draft/task mutations and view switches (leaving the composer
        // autosaves) refresh the rail; the editor observe carries the live
        // compose buffer while typing. The state observe is filtered to view
        // switches so a pane drag does not re-read the DB per mouse move.
        let mut last_view = self.state.read(cx).view;
        cx.observe(&self.state, move |shell, _, cx| {
            let view = shell.state.read(cx).view;
            if view != last_view {
                last_view = view;
                shell.refresh_rail(cx);
            }
        })
        .detach();
        cx.observe(&self.compose_sheet, |shell, _, cx| {
            shell.refresh_rail(cx);
            shell.observe_compose_editor(cx);
        })
        .detach();
        self.observe_compose_editor(cx);
    }

    /// Keeps the editor observation on the composer's CURRENT editor entity
    /// (a new draft replaces it).
    fn observe_compose_editor(&mut self, cx: &mut Context<Self>) {
        let editor = self.compose_sheet.read(cx).editor();
        if self.observed_editor.as_ref() == Some(&editor) {
            return;
        }
        self.observed_editor = Some(editor.clone());
        cx.observe(&editor, |shell, _, cx| shell.refresh_rail(cx))
            .detach();
    }

    /// Attaches the agenda callbacks to an agenda entity (initial wiring and
    /// re-wiring after `app/calendar.rs`'s loader replaced the entity).
    fn wire_agenda_callbacks(&self, agenda: &Entity<RailAgenda>, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        agenda.update(cx, |agenda, _| {
            agenda.set_on_open_event({
                let shell = shell.clone();
                move |event, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.open_rail_event(event, cx));
                }
            });
            agenda.set_on_join({
                let shell = shell.clone();
                move |url, _, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.open_join_url(url, cx));
                }
            });
            agenda.set_on_open_calendar({
                let shell = shell.clone();
                move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.set_view(ShellView::Calendar, cx));
                }
            });
        });
    }

    /// Render-time reconciliation of the shell's agenda entity into the
    /// rail's interior slot: when `app/calendar.rs`'s loader replaced the
    /// entity, re-attach the callbacks, hand it to the rail and refresh its
    /// data (with join links) in place. A no-op when nothing changed, so the
    /// render cannot loop.
    pub(crate) fn sync_rail_agenda(&mut self, cx: &mut Context<Self>) {
        let agenda = self.rail_agenda.clone();
        let current = self.ferris_rail.read(cx).rail_agenda().cloned();
        if current.as_ref() == Some(&agenda) {
            return;
        }
        self.wire_agenda_callbacks(&agenda, cx);
        self.ferris_rail
            .update(cx, |rail, cx| rail.set_rail_agenda(Some(agenda), cx));
        self.refresh_rail_agenda(cx);
    }

    /// Populates the rail's data from the DB and the live compose buffer.
    pub(crate) fn refresh_rail(&mut self, cx: &mut Context<Self>) {
        let now_ms = chrono::Local::now().timestamp_millis();
        let (phase, draft_key, live_text, subject) = {
            let sheet = self.compose_sheet.read(cx);
            let editor = sheet.editor();
            (
                sheet.phase(),
                sheet.draft_key().to_owned(),
                editor.read(cx).document().to_plain_text().to_owned(),
                sheet.subject().to_owned(),
            )
        };
        let composing = !matches!(phase, ComposerPhase::Idle | ComposerPhase::Sending);
        let live_key = (composing && !live_text.trim().is_empty()).then_some(draft_key);

        // The style belongs to the account of the open conversation.
        let account = {
            let list = self.inbox_list.read(cx);
            let selected = |row: &&crate::lists::MailRowData| {
                list.selected_key.as_ref() == Some(&row.thread_key)
            };
            let open = list.rows.iter().find(selected).map(|row| row.account_id);
            let accounts = &self.accounts;
            let found = accounts
                .iter()
                .find(|account| Some(account.id.unsigned_abs()) == open);
            found.or(accounts.first()).map(|account| {
                let name = Some(&account.account_name).filter(|name| !name.is_empty());
                (account.id, name.unwrap_or(&account.email).clone())
            })
        };
        let account_id = account.as_ref().map(|(id, _)| *id);
        let db = self.services.db().clone();
        let live_key_read = live_key.clone();
        let read = db.read(|conn| {
            let drafts = repos::list_drafts(conn).map_err(DbError::into_rusqlite)?;
            let tasks = repos::list_tasks(conn, repos::TaskStatus::Open, 1000)
                .map_err(DbError::into_rusqlite)?;
            let mut stmt = conn.prepare(
                "SELECT f.message_id, m.to_json, m.subject, m.date, f.nudged_at
                 FROM followups f JOIN messages m ON m.id = f.message_id
                 WHERE f.state = 'waiting' AND f.expects_reply = 1
                 ORDER BY f.message_id",
            )?;
            let waiting = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            // The live draft's thread name (latest message of the thread).
            let live_name = match &live_key_read {
                Some(key) => conn
                    .query_row(
                        "SELECT from_name, subject FROM messages WHERE thread_key = ?1
                         ORDER BY date DESC LIMIT 1",
                        [key],
                        |row| {
                            Ok((
                                row.get::<_, Option<String>>(0)?,
                                row.get::<_, Option<String>>(1)?,
                            ))
                        },
                    )
                    .ok(),
                None => None,
            };
            let style = account_id.and_then(|id| ferripost_ai::drafts::stored_profile(conn, id));
            Ok((drafts, tasks, waiting, live_name, style))
        });
        let (drafts, tasks, waiting, live_name, style) = match read {
            Ok(tuple) => tuple,
            Err(_) => {
                self.read_failed(cx);
                return;
            }
        };

        // Drafts: the live buffer first, then the saved drafts (newest
        // first), skipping the live thread's saved copy.
        let mut rail_drafts: Vec<RailDraft> = Vec::new();
        let mut draft_keys: Vec<String> = Vec::new();
        if let Some(key) = &live_key {
            let name = live_name
                .and_then(|(from_name, thread_subject)| {
                    from_name.filter(|name| !name.is_empty()).or(thread_subject)
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| {
                    if subject.is_empty() {
                        "?".to_owned()
                    } else {
                        subject.clone()
                    }
                });
            rail_drafts.push(RailDraft {
                name,
                excerpt: draft_excerpt_of(&live_text),
                live: true,
            });
            draft_keys.push(key.clone());
        }
        for draft in &drafts {
            if live_key.as_ref() == Some(&draft.thread_key) {
                continue;
            }
            rail_drafts.push(RailDraft {
                name: draft
                    .display_name
                    .clone()
                    .or_else(|| draft.subject.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "?".to_owned()),
                excerpt: draft_excerpt_of(&draft.text),
                live: false,
            });
            draft_keys.push(draft.thread_key.clone());
        }

        // Tasks: top 3 open plus the total count.
        let task_count = tasks.len();
        let open_tasks: Vec<RailTask> = tasks
            .iter()
            .take(3)
            .map(|task| RailTask {
                id: task.id,
                title: task.title.clone(),
                due_date: task.due_date.clone(),
            })
            .collect();

        // Waiting follow-ups: top 2 plus the total count; the same rows feed
        // the Waiting list so a nudge can select its item there.
        let today = chrono::Local::now().date_naive();
        let hits: Vec<WaitingHit> = waiting
            .iter()
            .map(
                |(message_id, to_json, subject, date, nudged_at)| WaitingHit {
                    message_id: *message_id,
                    to_addr: first_recipient(to_json.clone()),
                    subject: subject.clone(),
                    days_waiting: ((now_ms - date).max(0) / 86_400_000) as u32,
                    nudged_today: nudged_at.is_some_and(|at| {
                        chrono::DateTime::from_timestamp_millis(at)
                            .map(|dt| dt.with_timezone(&chrono::Local).date_naive() == today)
                            .unwrap_or(false)
                    }),
                },
            )
            .collect();
        let waiting_count = hits.len();
        let rail_waiting: Vec<RailWaiting> = hits
            .iter()
            .take(2)
            .map(|hit| RailWaiting {
                to_addr: hit.to_addr.clone(),
                days_waiting: hit.days_waiting,
            })
            .collect();

        // The live Ferris pose/status from the composer state (`railFerrisPose`;
        // the key status is unknown natively, so Ferris never claims
        // "asleep" without evidence).
        let pose = rail_ferris_pose(compose_mode(phase), None);
        let status = match pose {
            FerrisPose::Listen => FerrisStatus::Listening,
            FerrisPose::Scan => FerrisStatus::Drafting,
            FerrisPose::Asleep => FerrisStatus::AsleepNoKey,
            FerrisPose::Awake => FerrisStatus::Quiet,
        };

        let data = FerrisRailData {
            pose,
            status,
            drafts: rail_drafts,
            open_tasks,
            task_count,
            waiting: rail_waiting,
            waiting_count,
            voice_note: account
                .map(|(_, name)| voice_note(&name, style.as_ref()))
                .unwrap_or_default(),
        };
        self.rail_draft_keys = draft_keys;
        self.rail_waiting_ids = hits.iter().map(|hit| hit.message_id.to_string()).collect();
        self.ferris_rail
            .update(cx, |rail, cx| rail.set_data(data, cx));
        self.waiting_list.update(cx, |list, cx| {
            list.rows = hits
                .iter()
                .map(|hit| WaitingRow {
                    message_id: hit.message_id.to_string(),
                    to_addr: hit.to_addr.clone(),
                    subject: hit.subject.clone(),
                    days_waiting: hit.days_waiting,
                    nudged_today: hit.nudged_today,
                })
                .collect();
            cx.notify();
        });
        cx.notify();
    }

    /// Refreshes the agenda's data IN PLACE (today + tomorrow, visible
    /// calendars, real join links) without replacing the entity, so the
    /// wired callbacks survive.
    pub(crate) fn refresh_rail_agenda(&mut self, cx: &mut Context<Self>) {
        let (today, after_tomorrow) =
            crate::calendar_ui::agenda_range(chrono::Local::now().date_naive());
        let db = self.services.db().clone();
        let read = db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT i.object_id, i.calendar_id, i.recurrence_id, i.start_utc, i.end_utc,
                        i.all_day, i.start_day, i.end_day, i.summary, i.location, i.status,
                        o.has_rrule, i.is_override, o.pending_op IS NOT NULL, c.read_only, o.ics
                 FROM cal_instances i JOIN cal_objects o ON o.id=i.object_id
                 JOIN calendars c ON c.id=i.calendar_id
                 WHERE i.start_utc < ?2 AND i.end_utc > ?1
                   AND coalesce(i.status, '') NOT IN ('CANCELLED', 'DECLINED')
                 ORDER BY i.start_utc",
            )?;
            stmt.query_map([today, after_tomorrow], |row| {
                let object_id = row.get::<_, i64>(0)?;
                let recurrence_id = row.get::<_, Option<String>>(2)?;
                let day = |i: usize| -> rusqlite::Result<Option<chrono::NaiveDate>> {
                    Ok(row
                        .get::<_, Option<String>>(i)?
                        .and_then(|date| date.parse().ok()))
                };
                Ok((
                    CalendarInstance {
                        key: CalendarInstance::instance_key(object_id, recurrence_id.as_deref()),
                        object_id,
                        calendar_id: row.get(1)?,
                        recurrence_id,
                        start_utc: row.get(3)?,
                        end_utc: row.get(4)?,
                        all_day: row.get(5)?,
                        start_day: day(6)?,
                        end_day: day(7)?,
                        summary: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
                        location: row.get(9)?,
                        status: row.get(10)?,
                        recurring: row.get(11)?,
                        is_override: row.get(12)?,
                        pending: row.get(13)?,
                        read_only: row.get(14)?,
                    },
                    row.get::<_, Option<String>>(15)?.unwrap_or_default(),
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        });
        let rows = match read {
            Ok(rows) => rows,
            Err(_) => {
                self.read_failed(cx);
                return;
            }
        };
        let calendars = self.services.calendar_summaries().unwrap_or_default();
        let mut events: Vec<CalendarInstance> = Vec::new();
        let mut join_links: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        for (instance, ics) in rows {
            if !self.calendar_state.is_visible(instance.calendar_id) {
                continue;
            }
            join_links.insert(
                instance.key.clone(),
                join_link_of(&ics, instance.recurrence_id.as_deref()),
            );
            events.push(instance);
        }
        let agenda = self.rail_agenda.clone();
        agenda.update(cx, |agenda, cx| {
            agenda.set_data(&calendars, &events, &join_links, cx);
        });
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Rail callbacks
    // ------------------------------------------------------------------

    /// Review a rail draft: the live buffer reviews into the composer, a
    /// saved draft jumps to its thread.
    fn review_rail_draft(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self.rail_draft_keys.get(index).cloned() else {
            return;
        };
        let is_live = {
            let sheet = self.compose_sheet.read(cx);
            !matches!(sheet.phase(), ComposerPhase::Idle | ComposerPhase::Sending)
                && sheet.draft_key() == key
        };
        if is_live {
            self.set_view(ShellView::Compose, cx);
        } else {
            self.jump_to_thread(&key, cx);
        }
    }

    /// Deletes a rail draft's saved row and confirms with a toast. The live
    /// compose buffer is the editor's content, not a saved row — it stays
    /// until the text changes (the composer owns it).
    fn delete_rail_draft(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self.rail_draft_keys.get(index).cloned() else {
            return;
        };
        let deleted = self
            .services
            .db()
            .write(move |tx| repos::delete_draft(tx, &key).map_err(DbError::into_rusqlite));
        match deleted {
            Ok(true) => {
                let lang = self.state.read(cx).language;
                let now = chrono::Local::now().timestamp_millis();
                self.push_info_toast(t(lang, StringKey::ToastDraftDeleted).to_owned(), now, cx);
            }
            Ok(false) => {}
            Err(_) => {
                self.read_failed(cx);
                return;
            }
        }
        self.refresh_rail(cx);
        cx.notify();
    }

    /// Completes a rail task (`tasks:update {status: 'done'}`), then reloads.
    fn complete_rail_task(&mut self, id: i64, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let result = self.services.db().write(move |tx| {
            repos::toggle_task_done(tx, id, true, now).map_err(DbError::into_rusqlite)
        });
        if result.is_err() {
            self.read_failed(cx);
            return;
        }
        self.refresh_rail(cx);
        cx.notify();
    }

    /// Nudges a waiting follow-up: open the Waiting view and select the item.
    fn nudge_rail_waiting(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.rail_waiting_ids.get(index).cloned() else {
            return;
        };
        self.set_view(ShellView::Waiting, cx);
        self.waiting_list.update(cx, |list, cx| {
            list.selected_id = Some(id);
            cx.notify();
        });
    }

    /// Opens an agenda event in the Calendar view: anchor the day and select
    /// the event.
    fn open_rail_event(&mut self, event: &CalendarInstance, cx: &mut Context<Self>) {
        self.set_view(ShellView::Calendar, cx);
        let day = event.start_day.unwrap_or_else(|| {
            chrono::DateTime::from_timestamp_millis(event.start_utc)
                .map(|dt| dt.with_timezone(&chrono::Local).date_naive())
                .unwrap_or_else(|| chrono::Local::now().date_naive())
        });
        self.calendar_state.set_anchor(day);
        self.calendar_state.selected_key = Some(event.key.clone());
        self.sync_calendar_state(cx);
    }

    /// Opens a join link after a scheme check — HTTPS addresses only, the
    /// same rule the extraction applies (`app:openExternal`).
    fn open_join_url(&mut self, url: &str, cx: &mut Context<Self>) {
        let Ok(parsed) = url::Url::parse(url) else {
            return;
        };
        if parsed.scheme() != "https" || parsed.host_str().is_none() {
            return;
        }
        cx.open_url(url);
    }

    // ------------------------------------------------------------------
    // Toasts
    // ------------------------------------------------------------------

    /// Starts the toast ticker: countdown reconcile, expiry and the live
    /// countdown seconds.
    pub(crate) fn connect_toasts(&mut self, cx: &mut Context<Self>) {
        self.toast_task = Some(cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(TOAST_TICK_MS))
                    .await;
                if shell.update(cx, |shell, cx| shell.tick_toasts(cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// One tick of the toast clock: swap an ended countdown to its done
    /// text, advance expired info/action toasts, and reconcile the undo-send
    /// countdown with the composer's send queue.
    pub(crate) fn tick_toasts(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        let mut changed = false;

        // An ended countdown becomes its done info (`swapToDone`).
        if let Some(current) = self.toasts.current.clone()
            && let Some(countdown) = &current.countdown
            && now >= countdown.until_ms
        {
            self.toasts.current = Some(swap_to_done(&current, now));
            changed = true;
        }
        // Expired info/action toasts advance the queue.
        if let Some(current) = self.toasts.current.clone()
            && current.countdown.is_none()
            && current.expires_at_ms.is_some_and(|expires| now >= expires)
        {
            self.toasts.advance(now);
            changed = true;
        }

        // The undo-send countdown mirrors the composer's pending send.
        let pending = {
            let sheet = self.compose_sheet.read(cx);
            sheet.send_queue().pending().cloned()
        }
        .filter(|pending| now < epoch_ms(pending.send_at));
        let showing = self
            .toasts
            .current
            .as_ref()
            .filter(|toast| toast.id == UNDO_TOAST_ID && toast.countdown.is_some())
            .cloned();
        match pending {
            Some(pending) => {
                let send_at_ms = epoch_ms(pending.send_at);
                let current_until = showing
                    .as_ref()
                    .and_then(|toast| toast.countdown.as_ref())
                    .map(|countdown| countdown.until_ms);
                if current_until != Some(send_at_ms) {
                    let lang = self.state.read(cx).language;
                    let addr = pending.from_addr.clone();
                    // "{n}" stays literal in the template; the host fills in
                    // the live seconds at render time.
                    let template = fmt(
                        lang,
                        StringKey::ToastSendingIn,
                        &[("addr", addr.as_str()), ("n", "{n}")],
                    );
                    let done = fmt(lang, StringKey::ToastSentAs, &[("addr", addr.as_str())]);
                    self.toasts.push(
                        Toast {
                            id: UNDO_TOAST_ID,
                            kind: ToastKind::Countdown,
                            text: template.clone(),
                            action: Some(ToastAction {
                                label: t(lang, StringKey::ToastUndo).to_owned(),
                                kbd: Some("Z".to_owned()),
                            }),
                            secondary: Some(ToastAction {
                                label: t(lang, StringKey::ToastSendNow).to_owned(),
                                kbd: None,
                            }),
                            ferris: false,
                            dismiss: false,
                            created_at_ms: now,
                            duration_ms: None,
                            expires_at_ms: None,
                            countdown: Some(Countdown {
                                until_ms: send_at_ms,
                                text_template: template,
                                done_text: done,
                            }),
                        },
                        now,
                    );
                    changed = true;
                }
            }
            None => {
                // No send inside its window: an ended countdown was already
                // swapped to its done text above; a still-running countdown
                // whose send finished early ("Send now") is dropped.
                if let Some(showing) = showing
                    && showing
                        .countdown
                        .as_ref()
                        .is_some_and(|countdown| now < countdown.until_ms)
                {
                    self.toasts.dismiss(UNDO_TOAST_ID, now);
                    changed = true;
                }
            }
        }

        // Live countdown seconds need a repaint every tick.
        if self
            .toasts
            .current
            .as_ref()
            .is_some_and(|toast| toast.countdown.is_some())
        {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// The host's primary button: the countdown's "Undo" cancels the send;
    /// any other toast's action simply acknowledges it.
    pub(crate) fn toast_primary(&mut self, cx: &mut Context<Self>) {
        let is_undo = self
            .toasts
            .current
            .as_ref()
            .is_some_and(|toast| toast.id == UNDO_TOAST_ID && toast.countdown.is_some());
        if is_undo || self.toast_undoes_removal() {
            self.undo_last(cx);
        }
        self.dismiss_current_toast(cx);
    }

    /// The host's secondary button: the countdown's "Send now" finishes the
    /// undo window early so the outbox worker sends immediately.
    pub(crate) fn toast_secondary(&mut self, cx: &mut Context<Self>) {
        let is_undo = self
            .toasts
            .current
            .as_ref()
            .is_some_and(|toast| toast.id == UNDO_TOAST_ID && toast.countdown.is_some());
        if is_undo {
            let outbox_id = {
                let sheet = self.compose_sheet.read(cx);
                sheet
                    .send_queue()
                    .pending()
                    .map(|pending| pending.outbox_id)
            };
            if let Some(id) = outbox_id {
                self.compose_sheet
                    .update(cx, |sheet, cx| sheet.finish_undo_window(id, cx));
            }
        }
        self.dismiss_current_toast(cx);
    }

    /// The host's dismiss button.
    pub(crate) fn toast_dismiss(&mut self, cx: &mut Context<Self>) {
        self.dismiss_current_toast(cx);
    }

    fn dismiss_current_toast(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Local::now().timestamp_millis();
        if let Some(id) = self.toasts.current.as_ref().map(|toast| toast.id) {
            self.toasts.dismiss(id, now);
        }
        cx.notify();
    }

    /// Pushes an info toast with a fresh sequence id.
    pub(crate) fn push_info_toast(&mut self, text: String, now: i64, cx: &mut Context<Self>) {
        self.toast_seq += 1;
        let id = self.toast_seq;
        self.toasts.push(Toast::info(id, text, now), now);
        cx.notify();
    }

    // ------------------------------------------------------------------
    // AI status
    // ------------------------------------------------------------------

    /// Wires the top bar's AI status: `local_only` from the settings table
    /// and the last probed health, then (re)runs the probe.
    pub(crate) fn connect_ai_status(&mut self, cx: &mut Context<Self>) {
        self.refresh_ai_status(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::voice_note;
    use ferripost_ai::drafts::StyleProfile;

    #[test]
    fn voice_note_names_the_account_and_its_learned_style() {
        assert_eq!(voice_note("Work", None), "Work");
        assert_eq!(voice_note("Work", Some(&StyleProfile::default())), "Work");
        let style = StyleProfile {
            languages: ["de", "en", "fr"].map(str::to_owned).to_vec(),
            style_notes: ["short", "warm", "no emoji"].map(str::to_owned).to_vec(),
            ..Default::default()
        };
        let note = voice_note("Work", Some(&style));
        assert_eq!(note, "Work — short · warm · de/en");
    }
}
