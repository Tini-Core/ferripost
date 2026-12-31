//! Saving and deleting events. The service notifies guests and organizers by
//! itself, so every step here is one that the user asked for.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::change::{Answer, Change, Myself, change, creation, notes_above_meeting};
use super::client::{
    EVENT_FIELDS, GraphClient, PREFER_HTML, PREFER_TEXT, href_of, query_value, read_event, segment,
};
use super::event::{GraphEvent, UID_PROPERTY, to_calendar, wrapped_uid};
use crate::calendar::edit::occurrence_component;
use crate::calendar::ics::{
    Component, parse_calendar, read_time, recurrence_id_of, recurrence_id_to_utc_ms,
    split_components,
};
use crate::calendar::recurrence::exdates_of;
use crate::calendar::sync::Written;
use crate::calendar::tz::{DAY_MS, Zone, resolve_zone};
use crate::dav::DavError;

/// Marks an event that left the calendar with the answer of the user.
const GONE: &str = "gone";

/// What a change has done so far.
#[derive(Default)]
struct Progress {
    changed: bool,
    etag: Option<String>,
}

fn status(status: u16) -> DavError {
    DavError::Http {
        status,
        dav_error: String::new(),
        retry_after_ms: None,
    }
}

fn is_gone(error: &DavError) -> bool {
    matches!(error.status(), Some(404 | 410))
}

fn same_version(event: &GraphEvent, etag: Option<&str>) -> bool {
    etag.is_none_or(|etag| event.etag.as_deref() == Some(etag))
}

fn main_event(root: &Component) -> Option<&Component> {
    let (master, exceptions) = split_components(root, "VEVENT");
    master.or_else(|| exceptions.first().copied())
}

/// The slots of a series that have an event of their own.
fn exceptions_of(root: &Component) -> BTreeSet<String> {
    let (master, exceptions) = split_components(root, "VEVENT");
    if master.is_none() {
        return BTreeSet::new();
    }
    exceptions
        .iter()
        .filter_map(|event| read_time(event.prop("RECURRENCE-ID"), None))
        .map(|slot| recurrence_id_of(&slot))
        .collect()
}

/// How one meeting of a series differs from what the user wants.
fn meeting_change(
    now: &Component,
    event: &GraphEvent,
    wanted: &Component,
    slot: &str,
    me: &Myself,
) -> Result<Option<Change>, DavError> {
    // A slot that one side does not have was deleted or is out of the rule.
    let (Ok(now), Ok(wanted)) = (
        occurrence_component(now, slot),
        occurrence_component(wanted, slot),
    ) else {
        return Ok(None);
    };
    let change = change(Some(&now), event, &wanted, me)?;
    Ok((!change.is_empty()).then_some(change))
}

impl GraphClient {
    fn calendar_of(&self, event: &GraphEvent) -> Result<Component, DavError> {
        to_calendar(event, &self.me.address).ok_or(DavError::InvalidAnswer)
    }

    pub(super) async fn save(
        &self,
        url: &str,
        ics: &str,
        base_etag: Option<&str>,
        create: bool,
    ) -> Result<Written, DavError> {
        let unreadable = DavError::Unsupported("this event");
        let Ok(wanted) = parse_calendar(ics) else {
            return Err(unreadable);
        };
        let Some(main) = main_event(&wanted) else {
            return Err(unreadable);
        };
        let mut progress = Progress::default();
        let (mut url, mut href) = (url.to_owned(), None);
        let current = if create {
            let events = url
                .rsplit_once('/')
                .map(|(events, _)| events.to_owned())
                .ok_or(DavError::InvalidAnswer)?;
            // An earlier attempt may have got through without its answer, or
            // the invitation was put there by the service.
            let uid = main.prop_text("UID").unwrap_or_default();
            let event = match self.find(&events, &uid).await? {
                Some(event) => event,
                None => self.create(&events, &wanted, main).await?,
            };
            url = format!("{events}/{}", segment(&event.id));
            href = Some(href_of(&format!("{events}/"), &event.id)?);
            event
        } else {
            match self.event(&url).await {
                Err(error) if is_gone(&error) => return Err(status(412)),
                event => event?,
            }
        };
        if !create && !same_version(&current, base_etag) {
            return Err(status(412));
        }
        let result = self.update(&url, current, &wanted, main, &mut progress);
        match result.await {
            Ok(event) => Ok(Written {
                etag: event
                    .as_ref()
                    .map_or_else(|| Some(GONE.to_owned()), |event| event.etag.clone()),
                ics: event.map(|event| self.ics(&event)).transpose()?,
                href,
            }),
            // A new event is found again by its UID.
            Err(error) if progress.changed && !create => {
                let now = self.event(&url).await.ok().and_then(|event| event.etag);
                Err(DavError::PartlyDone {
                    etag: now
                        .or(progress.etag)
                        .or_else(|| base_etag.map(str::to_owned)),
                    source: Box::new(error),
                })
            }
            Err(error) => Err(error),
        }
    }

    async fn find(&self, events: &str, uid: &str) -> Result<Option<GraphEvent>, DavError> {
        if uid.is_empty() {
            return Ok(None);
        }
        let quoted = uid.replace('\'', "''");
        let by_property = format!(
            "singleValueExtendedProperties/any(ep:ep/id eq '{UID_PROPERTY}' and \
             ep/value eq '{quoted}')"
        );
        let by_uid = format!("iCalUId eq '{quoted}' or iCalUId eq '{}'", wrapped_uid(uid));
        for filter in [by_property, by_uid] {
            let filter = query_value(&filter);
            let answer = self
                .read_json(&format!("{events}?$filter={filter}&$select=id&$top=1"))
                .await?;
            if let Some(id) = answer["value"][0]["id"].as_str() {
                let url = format!("{events}/{}", segment(id));
                return self.event(&url).await.map(Some);
            }
        }
        Ok(None)
    }

    async fn create(
        &self,
        events: &str,
        wanted: &Component,
        main: &Component,
    ) -> Result<GraphEvent, DavError> {
        // Refuse what the service cannot keep before anybody is invited.
        let change_now = creation(main, &self.me)?;
        for slot in exceptions_of(wanted) {
            if let Ok(meeting) = occurrence_component(wanted, &slot) {
                change(None, &GraphEvent::default(), &meeting, &self.me)?;
            }
        }
        let body = Value::Object(change_now.fields);
        let made = self
            .send("POST", events, Some(&body), None, PREFER_TEXT)
            .await?;
        let made = read_event(made)?;
        self.event(&format!("{events}/{}", segment(&made.id))).await
    }

    /// Makes the event at `url` what the user wants. `None`: it is not in the
    /// calendar any more.
    async fn update(
        &self,
        url: &str,
        mut event: GraphEvent,
        wanted: &Component,
        main: &Component,
        progress: &mut Progress,
    ) -> Result<Option<GraphEvent>, DavError> {
        let mut now = self.calendar_of(&event)?;
        let now_main = main_event(&now).ok_or(DavError::InvalidAnswer)?;
        let wanted_change = change(Some(now_main), &event, main, &self.me)?;
        let moves = wanted_change.moves_series;
        self.check_meetings(&now, &event, wanted, moves)?;

        if wanted_change.cancel {
            progress.changed = true;
            self.act(url, "cancel", &json!({})).await?;
            return Ok(None);
        }
        let stays = self.apply(url, &event, wanted_change, progress).await?;
        if !stays {
            return Ok(None);
        }
        if moves {
            event = self.event(url).await?;
            now = self.calendar_of(&event)?;
        }
        self.save_meetings(url, &event, &now, wanted, progress)
            .await?;
        if progress.changed {
            event = self.event(url).await?;
        }
        Ok(Some(event))
    }

    /// Refuses what the service cannot do before anything is changed.
    fn check_meetings(
        &self,
        now: &Component,
        event: &GraphEvent,
        wanted: &Component,
        moves: bool,
    ) -> Result<(), DavError> {
        let deleted = |root: &Component| main_event(root).map(exdates_of).unwrap_or_default();
        let wanted_deleted = deleted(wanted);
        if !moves
            && main_event(wanted).is_some_and(|main| main.has_prop("RRULE"))
            && !deleted(now).is_subset(&wanted_deleted)
        {
            return Err(DavError::Unsupported(
                "bringing back a deleted meeting of a series",
            ));
        }
        for slot in exceptions_of(wanted) {
            meeting_change(now, event, wanted, &slot, &self.me)?;
        }
        Ok(())
    }

    /// Sends the change of one event. `false`: the event left the calendar.
    async fn apply(
        &self,
        url: &str,
        event: &GraphEvent,
        mut change: Change,
        progress: &mut Progress,
    ) -> Result<bool, DavError> {
        // Read first, so that a failure here changes nothing.
        if let Some(notes) = change.notes.take() {
            let page = self
                .send(
                    "GET",
                    &format!("{url}?$select=body"),
                    None,
                    None,
                    PREFER_HTML,
                )
                .await?;
            let html = page["body"]["content"].as_str().unwrap_or_default();
            let html = notes_above_meeting(html, &notes)
                .ok_or(DavError::Unsupported("new notes for this online meeting"))?;
            let body = json!({"contentType": "html", "content": html});
            change.fields.insert("body".to_owned(), body);
        }
        if let Some(Answer { action, notify }) = change.answer {
            self.act(url, action, &json!({"sendResponse": notify}))
                .await?;
            progress.changed = true;
            if action == "decline" {
                return Ok(false);
            }
        }
        if !change.fields.is_empty() {
            let etag = event.etag.as_deref().filter(|_| !progress.changed);
            let body = Value::Object(change.fields);
            let saved = self
                .send("PATCH", url, Some(&body), etag, PREFER_TEXT)
                .await?;
            progress.changed = true;
            progress.etag = saved["@odata.etag"].as_str().map(str::to_owned);
        }
        Ok(true)
    }

    /// Deletes and changes single meetings of a series.
    async fn save_meetings(
        &self,
        url: &str,
        event: &GraphEvent,
        now: &Component,
        wanted: &Component,
        progress: &mut Progress,
    ) -> Result<(), DavError> {
        let (Some(now_main), Some(main)) = (main_event(now), main_event(wanted)) else {
            return Ok(());
        };
        if !now_main.has_prop("RRULE") || !main.has_prop("RRULE") {
            return Ok(());
        }
        let deleted = exdates_of(now_main);
        let mut gone: Vec<String> = exdates_of(main).difference(&deleted).cloned().collect();
        gone.sort();
        for slot in &gone {
            // Nothing to do where the series has no meeting.
            if let Some((url, meeting)) = self.meeting(url, event, now, slot).await? {
                self.leave(&url, &meeting).await?;
                progress.changed = true;
            }
        }
        let mut slots = exceptions_of(now);
        slots.extend(exceptions_of(wanted));
        for slot in slots.iter().filter(|slot| !gone.contains(slot)) {
            let Some(first) = meeting_change(now, event, wanted, slot, &self.me)? else {
                continue;
            };
            let Some((url, meeting)) = self.meeting(url, event, now, slot).await? else {
                return Err(DavError::Unsupported("a change to this meeting"));
            };
            // Said again with what only the meeting itself knows.
            let change = meeting_change(now, &meeting, wanted, slot, &self.me)?.unwrap_or(first);
            self.apply(&url, &GraphEvent::default(), change, progress)
                .await?;
        }
        Ok(())
    }

    /// The meeting of a series in one slot, wherever it was moved to.
    async fn meeting(
        &self,
        series_url: &str,
        series: &GraphEvent,
        now: &Component,
        slot: &str,
    ) -> Result<Option<(String, GraphEvent)>, DavError> {
        let events = series_url
            .rsplit_once('/')
            .map_or(series_url, |(events, _)| events);
        let start = main_event(now)
            .and_then(|main| read_time(main.prop("DTSTART"), None))
            .ok_or(DavError::InvalidAnswer)?;
        let zone = resolve_zone(start.tzid.as_deref());
        let at = recurrence_id_to_utc_ms(slot).ok_or(DavError::InvalidAnswer)?;
        let in_slot = |meeting: &GraphEvent| {
            let original = match meeting.slot(start.all_day, start.wall, &zone) {
                Some(wall) if start.all_day => Some(wall.as_utc_ms()),
                Some(wall) => Some(zone.wall_to_utc_ms(wall)),
                None => meeting.start.as_ref().and_then(|start| start.utc_ms()),
            };
            original == Some(at)
        };
        let known = series
            .exception_occurrences
            .iter()
            .find(|exception| in_slot(exception));
        if let Some(known) = known {
            let url = format!("{events}/{}", segment(&known.id));
            return Ok(Some((url, known.clone())));
        }
        let day = |ms: i64| Zone::utc().utc_to_wall(ms).to_iso_string();
        let query = format!(
            "startDateTime={}Z&endDateTime={}Z&$top=100&$select={EVENT_FIELDS}",
            day(at - 2 * DAY_MS),
            day(at + 2 * DAY_MS)
        );
        let mut found = None;
        self.pages(&format!("{series_url}/instances?{query}"), |meeting| {
            let meeting = read_event(meeting)?;
            if found.is_none() && in_slot(&meeting) {
                found = Some(meeting);
            }
            Ok(())
        })
        .await?;
        Ok(found.map(|meeting| {
            let url = format!("{events}/{}", segment(&meeting.id));
            (url, meeting)
        }))
    }

    async fn act(&self, url: &str, action: &str, body: &Value) -> Result<(), DavError> {
        let url = format!("{url}/{action}");
        self.send("POST", &url, Some(body), None, PREFER_TEXT)
            .await
            .map(|_| ())
    }

    pub(super) async fn take_out(
        &self,
        url: &str,
        base_etag: Option<&str>,
    ) -> Result<(), DavError> {
        let event = self.event(url).await?;
        if !same_version(&event, base_etag) {
            return Err(status(412));
        }
        self.leave(url, &event).await
    }

    /// Deletes an event. As on other calendar servers, a guest who deletes a
    /// meeting declines it.
    async fn leave(&self, url: &str, event: &GraphEvent) -> Result<(), DavError> {
        let now = chrono::Utc::now().timestamp_millis();
        let ended = event
            .end
            .as_ref()
            .and_then(|end| end.utc_ms())
            .is_some_and(|end| end <= now && !event.is_series());
        let mut etag = event.etag.as_deref();
        if event.is_guest()
            && !event.is_cancelled
            && !ended
            && event.answer() != "DECLINED"
            && event.response_requested != Some(false)
        {
            self.act(url, "decline", &json!({"sendResponse": true}))
                .await?;
            etag = None;
        }
        match self.send("DELETE", url, None, etag, PREFER_TEXT).await {
            Err(error) if !is_gone(&error) => Err(error),
            _ => Ok(()),
        }
    }
}
