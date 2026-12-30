//! When colleagues are busy. Only accounts of an organization can ask.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::client::{GraphClient, PREFER_TEXT};
use super::event::GraphTime;
use crate::calendar::tz::{DAY_MS, Zone};
use crate::dav::DavError;
use crate::itip::{BusyInterval, BusyType, merge_busy};

/// The service takes this many people at once.
const PEOPLE: usize = 20;
const MAX_RANGE_MS: i64 = 42 * DAY_MS;
const SLOT_MINUTES: i64 = 15;

impl GraphClient {
    /// People the service knows nothing about are missing in the answer.
    pub async fn free_busy(
        &self,
        people: &[String],
        start_utc: i64,
        end_utc: i64,
    ) -> Result<HashMap<String, Vec<BusyInterval>>, DavError> {
        let end_utc = end_utc.min(start_utc + MAX_RANGE_MS);
        let time = |ms: i64| {
            let wall = Zone::utc().utc_to_wall(ms).to_iso_string();
            json!({"dateTime": wall, "timeZone": "UTC"})
        };
        let url = format!("{}calendar/getSchedule", self.home());
        let mut found = HashMap::new();
        for people in people.chunks(PEOPLE) {
            let body = json!({
                "schedules": people,
                "startTime": time(start_utc),
                "endTime": time(end_utc),
                "availabilityViewInterval": SLOT_MINUTES,
            });
            let answer = self
                .send("POST", &url, Some(&body), None, PREFER_TEXT)
                .await?;
            for person in answer["value"].as_array().into_iter().flatten() {
                let known = person.get("error").is_none_or(Value::is_null);
                if let Some(address) = person["scheduleId"].as_str().filter(|_| known) {
                    let busy = merge_busy(busy_of(person, start_utc));
                    found.insert(address.to_lowercase(), busy);
                }
            }
        }
        Ok(found)
    }
}

fn busy_of(person: &Value, start_utc: i64) -> Vec<BusyInterval> {
    let interval = |start_utc, end_utc, busy_type| BusyInterval {
        start_utc,
        end_utc,
        busy_type,
    };
    if let Some(items) = person["scheduleItems"]
        .as_array()
        .filter(|items| !items.is_empty())
    {
        let time = |value: &Value| {
            let time: GraphTime = serde_json::from_value(value.clone()).ok()?;
            time.utc_ms()
        };
        return items
            .iter()
            .filter_map(|item| {
                let busy = match item["status"].as_str()? {
                    "free" | "workingElsewhere" => return None,
                    "tentative" => BusyType::BusyTentative,
                    "oof" => BusyType::BusyUnavailable,
                    _ => BusyType::Busy,
                };
                Some(interval(time(&item["start"])?, time(&item["end"])?, busy))
            })
            .collect();
    }
    // Some colleagues share only one digit per slot.
    let slot = SLOT_MINUTES * 60_000;
    let view = person["availabilityView"].as_str().unwrap_or_default();
    let mut at = start_utc;
    let mut busy = Vec::new();
    for digit in view.chars() {
        let kind = match digit {
            '1' => Some(BusyType::BusyTentative),
            '2' => Some(BusyType::Busy),
            '3' => Some(BusyType::BusyUnavailable),
            _ => None,
        };
        busy.extend(kind.map(|kind| interval(at, at + slot, kind)));
        at += slot;
    }
    busy
}
