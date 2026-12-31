//! Requests to Microsoft Graph, and what the calendar sync reads through them.

use std::collections::HashMap;
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use url::Url;

use super::change::Myself;
use super::event::{CALL_PROPERTY, GraphEvent, UID_PROPERTY, to_ics};
use crate::calendar::sync::{
    CalendarChanges, CalendarListOutcome, CalendarServer, DavCalendarInfo, FetchedObject, Written,
};
use crate::dav::discovery::{MultigetOutcome, normalize_calendar_color};
use crate::dav::{
    DavClientOptions, DavCredentials, DavError, DavHttpClient, DavRequestInit, SyncBatch, SyncError,
};

/// Ids that stay the same when an event is moved, and notes as plain text.
pub(super) const PREFER_TEXT: &str = "IdType=\"ImmutableId\", outlook.body-content-type=\"text\"";
pub(super) const PREFER_HTML: &str = "IdType=\"ImmutableId\", outlook.body-content-type=\"html\"";

pub(super) const EVENT_FIELDS: &str = "id,iCalUId,type,subject,body,start,end,\
    originalStartTimeZone,originalStart,occurrenceId,isAllDay,isCancelled,isOrganizer,showAs,\
    sensitivity,isReminderOn,reminderMinutesBeforeStart,location,recurrence,attendees,organizer,\
    responseStatus,responseRequested,isOnlineMeeting,onlineMeeting,onlineMeetingUrl,categories,\
    createdDateTime,lastModifiedDateTime";

/// The service takes this many requests in one.
const BATCH: usize = 20;
/// More than this at once and the service asks to slow down.
const MAX_BATCHES: usize = 2;
const MAX_PAGES: usize = 1_000;
const MAX_TRIES: usize = 4;
const MAX_WAIT: Duration = Duration::from_secs(10);

const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~')
    .remove(b'=');

pub(super) fn segment(id: &str) -> String {
    utf8_percent_encode(id, SEGMENT).to_string()
}

pub(super) fn query_value(value: &str) -> String {
    utf8_percent_encode(value, NON_ALPHANUMERIC).to_string()
}

pub struct GraphClient {
    http: DavHttpClient,
    home: String,
    pub(super) me: Myself,
    batches: Semaphore,
}

impl GraphClient {
    /// `home_url` is [`super::HOME_URL`]; the token goes nowhere else.
    pub fn new(token: &str, home_url: &str, me: Myself) -> Result<Self, DavError> {
        let credentials = DavCredentials::Token(token.to_owned().into());
        let options = DavClientOptions::signed_in(credentials, home_url)?;
        Ok(Self {
            http: DavHttpClient::new(options)?,
            home: home_url.to_owned(),
            me,
            batches: Semaphore::new(MAX_BATCHES),
        })
    }

    pub(super) fn home(&self) -> &str {
        &self.home
    }

    fn root(&self) -> &str {
        self.home.strip_suffix("/me/").unwrap_or(&self.home)
    }

    /// Sends one request and reads the answer, `Null` when it has none.
    pub(super) async fn send(
        &self,
        method: &str,
        url: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
        prefer: &str,
    ) -> Result<Value, DavError> {
        let mut headers = vec![("prefer".to_owned(), prefer.to_owned())];
        if let Some(etag) = if_match {
            headers.push(("if-match".to_owned(), etag.to_owned()));
        }
        if body.is_some() {
            headers.push(("content-type".to_owned(), "application/json".to_owned()));
        }
        let init = DavRequestInit {
            headers,
            body: body.map(|body| body.to_string().into_bytes()),
            depth: None,
        };
        let mut tries = 1;
        loop {
            match self.http.request(method, url, &init).await {
                Ok(answer) if answer.body.is_empty() => return Ok(Value::Null),
                Ok(answer) => {
                    return serde_json::from_slice(&answer.body)
                        .map_err(|_| DavError::InvalidAnswer);
                }
                Err(DavError::Http {
                    status,
                    retry_after_ms,
                    dav_error,
                }) if tries < MAX_TRIES
                    // Only a refused request can go out twice without harm.
                    && (status == 429 || (status == 503 && method == "GET")) =>
                {
                    let wait = Duration::from_millis(retry_after_ms.unwrap_or(1_000));
                    if wait > MAX_WAIT {
                        return Err(DavError::Http {
                            status,
                            dav_error,
                            retry_after_ms,
                        });
                    }
                    tokio::time::sleep(wait).await;
                    tries += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub(super) async fn read_json(&self, url: &str) -> Result<Value, DavError> {
        self.send("GET", url, None, None, PREFER_TEXT).await
    }

    /// All pages of a list. The last value is the link to ask for changes
    /// later, where the service gives one.
    pub(super) async fn pages(
        &self,
        first: &str,
        mut each: impl FnMut(Value) -> Result<(), DavError>,
    ) -> Result<Option<String>, DavError> {
        let mut url = first.to_owned();
        for _ in 0..MAX_PAGES {
            let mut page = self.read_json(&url).await?;
            let Some(Value::Array(items)) = page.get_mut("value").map(Value::take) else {
                return Err(DavError::InvalidAnswer);
            };
            for item in items {
                each(item)?;
            }
            let link = |name: &str| page.get(name).and_then(Value::as_str).map(str::to_owned);
            let Some(next) = link("@odata.nextLink") else {
                return Ok(link("@odata.deltaLink"));
            };
            url = self.own_address(next)?;
        }
        Err(DavError::ResponseTooLarge)
    }

    /// Links from an answer must lead to the same service.
    pub(super) fn own_address(&self, link: String) -> Result<String, DavError> {
        let ours = Url::parse(&link).is_ok_and(|url| self.http.approved_origin().matches(&url));
        ours.then_some(link).ok_or(DavError::InvalidAnswer)
    }

    /// Reads many addresses at once. Each has its own answer or HTTP status.
    pub(super) async fn read_many(
        &self,
        urls: &[String],
    ) -> Result<Vec<Result<Value, u16>>, DavError> {
        let mut answers: Vec<Result<Value, u16>> = Vec::with_capacity(urls.len());
        for urls in urls.chunks(BATCH) {
            answers.extend(self.read_batch(urls).await?);
        }
        Ok(answers)
    }

    async fn read_batch(&self, urls: &[String]) -> Result<Vec<Result<Value, u16>>, DavError> {
        let _turn = self.batches.acquire().await;
        let root = self.root();
        let mut answers: Vec<Option<Result<Value, u16>>> = vec![None; urls.len()];
        for tries in 1..=MAX_TRIES {
            let requests: Vec<Value> = urls
                .iter()
                .enumerate()
                .filter(|(i, _)| answers[*i].is_none())
                .map(|(i, url)| {
                    json!({
                        "id": i.to_string(),
                        "method": "GET",
                        "url": url.strip_prefix(root).unwrap_or(url),
                        "headers": {"Prefer": PREFER_TEXT},
                    })
                })
                .collect();
            let body = json!({"requests": requests});
            let batch = format!("{root}/$batch");
            let mut answer = self
                .send("POST", &batch, Some(&body), None, PREFER_TEXT)
                .await?;
            let Some(Value::Array(parts)) = answer.get_mut("responses").map(Value::take) else {
                return Err(DavError::InvalidAnswer);
            };
            let mut wait = Duration::ZERO;
            for mut part in parts {
                let slot = part["id"]
                    .as_str()
                    .and_then(|id| id.parse::<usize>().ok())
                    .and_then(|i| answers.get_mut(i))
                    .ok_or(DavError::InvalidAnswer)?;
                let status = part["status"]
                    .as_u64()
                    .and_then(|status| u16::try_from(status).ok())
                    .ok_or(DavError::InvalidAnswer)?;
                match status {
                    200..300 => *slot = Some(Ok(part["body"].take())),
                    401 => return Err(DavError::Auth),
                    429 | 503 | 504 if tries < MAX_TRIES => {
                        let seconds = part["headers"]["Retry-After"]
                            .as_str()
                            .and_then(|seconds| seconds.parse().ok())
                            .unwrap_or(1);
                        wait = wait.max(Duration::from_secs(seconds).min(MAX_WAIT));
                    }
                    status => *slot = Some(Err(status)),
                }
            }
            if answers.iter().all(Option::is_some) {
                break;
            }
            tokio::time::sleep(wait).await;
        }
        Ok(answers
            .into_iter()
            .map(|answer| answer.unwrap_or(Err(503)))
            .collect())
    }

    pub(super) fn event_query(series: bool) -> String {
        let properties = query_value(&format!(
            "id eq '{UID_PROPERTY}' or id eq '{CALL_PROPERTY}'"
        ));
        let expand = format!("singleValueExtendedProperties($filter={properties})");
        if series {
            format!(
                "$select={EVENT_FIELDS},cancelledOccurrences,exceptionOccurrences\
                 &$expand=exceptionOccurrences,{expand}"
            )
        } else {
            format!("$select={EVENT_FIELDS}&$expand={expand}")
        }
    }

    /// An event as it is now, a series with its exceptions.
    pub(super) async fn event(&self, url: &str) -> Result<GraphEvent, DavError> {
        let read = async |series| {
            let query = Self::event_query(series);
            read_event(self.read_json(&format!("{url}?{query}")).await?)
        };
        let event = read(false).await?;
        if event.is_series() {
            return read(true).await;
        }
        Ok(event)
    }

    pub(super) fn ics(&self, event: &GraphEvent) -> Result<String, DavError> {
        to_ics(event, &self.me.address).ok_or(DavError::InvalidAnswer)
    }
}

pub(super) fn read_event(value: Value) -> Result<GraphEvent, DavError> {
    serde_json::from_value(value).map_err(|_| DavError::InvalidAnswer)
}

fn text(value: &Value, name: &str) -> Option<String> {
    let text = value.get(name)?.as_str()?;
    (!text.is_empty()).then(|| text.to_owned())
}

/// Where the events of a calendar are, without the slash at the end.
fn collection(calendar_url: &str) -> &str {
    calendar_url.trim_end_matches('/')
}

pub(super) fn href_of(calendar_url: &str, id: &str) -> Result<String, DavError> {
    let url = Url::parse(calendar_url).map_err(|_| DavError::InvalidAnswer)?;
    Ok(format!("{}/{}", collection(url.path()), segment(id)))
}

impl CalendarServer for GraphClient {
    async fn calendars(&self, home_url: &str) -> Result<CalendarListOutcome, DavError> {
        let mut found = Vec::new();
        self.pages(
            &format!(
                "{}calendars?$select=id,name,hexColor,canEdit&$top=100",
                self.home
            ),
            |calendar| {
                found.push(calendar);
                Ok(())
            },
        )
        .await?;
        let ids: Vec<Option<String>> = found.iter().map(|calendar| text(calendar, "id")).collect();
        let events: Vec<String> = ids
            .iter()
            .flatten()
            .map(|id| format!("{}calendars/{}/events", self.home, segment(id)))
            .collect();
        // The newest change and the number of events tell whether anything
        // happened since the last look.
        let newest: Vec<String> = events
            .iter()
            .map(|events| {
                format!(
                    "{events}?$orderby=lastModifiedDateTime%20desc&$top=1&$count=true\
                     &$select=id,changeKey,lastModifiedDateTime"
                )
            })
            .collect();
        let states = self.read_many(&newest).await?;
        let calendars = found
            .iter()
            .filter(|calendar| text(calendar, "id").is_some())
            .zip(events)
            .zip(states)
            .enumerate()
            .map(|(order, ((calendar, events), state))| DavCalendarInfo {
                url: format!("{events}/"),
                display_name: text(calendar, "name"),
                color: normalize_calendar_color(text(calendar, "hexColor").as_deref()),
                components: vec!["VEVENT".to_owned()],
                ctag: state.ok().and_then(|state| state_of(&state)),
                sync_token: None,
                read_only: calendar["canEdit"] == Value::Bool(false),
                supports_sync_collection: false,
                description: None,
                order: i64::try_from(order).ok(),
            })
            .collect();
        Ok(CalendarListOutcome {
            home_url: home_url.to_owned(),
            calendars,
            failed_or_skipped: ids.iter().filter(|id| id.is_none()).count(),
        })
    }

    async fn changes(
        &self,
        calendar_url: &str,
        _supports_sync: bool,
        _sync_token: Option<&str>,
    ) -> Result<CalendarChanges, SyncError> {
        let mut entries: HashMap<String, Option<String>> = HashMap::new();
        let first = format!("{}?$select=id&$top=500", collection(calendar_url));
        self.pages(&first, |event| {
            let id = text(&event, "id").ok_or(DavError::InvalidAnswer)?;
            entries.insert(href_of(calendar_url, &id)?, text(&event, "@odata.etag"));
            Ok(())
        })
        .await?;
        Ok(CalendarChanges {
            batch: SyncBatch::CompleteSnapshot {
                entries,
                sync_token: None,
            },
            sync_unsupported: false,
        })
    }

    async fn objects(
        &self,
        calendar_url: &str,
        hrefs: &[String],
    ) -> Result<MultigetOutcome<FetchedObject>, DavError> {
        let base = Url::parse(calendar_url).map_err(|_| DavError::InvalidAnswer)?;
        let addresses = |hrefs: &[&String], series| -> Result<Vec<String>, DavError> {
            let query = Self::event_query(series);
            hrefs
                .iter()
                .map(|href| {
                    let url = base.join(href).map_err(|_| DavError::InvalidAnswer)?;
                    Ok(format!("{url}?{query}"))
                })
                .collect()
        };
        let mut outcome = MultigetOutcome {
            fetched: Vec::new(),
            missing_hrefs: Vec::new(),
            unsolicited_hrefs: Vec::new(),
        };
        let mut series: Vec<&String> = Vec::new();
        let all: Vec<&String> = hrefs.iter().collect();
        for (hrefs, last) in [(all, false), (Vec::new(), true)] {
            let hrefs = if last {
                std::mem::take(&mut series)
            } else {
                hrefs
            };
            let answers = self.read_many(&addresses(&hrefs, last)?).await?;
            for (href, answer) in hrefs.into_iter().zip(answers) {
                match answer.map(read_event) {
                    Ok(Ok(event)) if event.is_series() && !last => series.push(href),
                    Ok(Ok(event)) => match self.ics(&event) {
                        Ok(ics) => outcome.fetched.push(FetchedObject {
                            href: href.clone(),
                            etag: event.etag,
                            ics,
                        }),
                        Err(_) => outcome.missing_hrefs.push(href.clone()),
                    },
                    _ => outcome.missing_hrefs.push(href.clone()),
                }
            }
        }
        Ok(outcome)
    }

    async fn read(&self, url: &str) -> Result<(String, Option<String>), DavError> {
        let event = self.event(url).await?;
        Ok((self.ics(&event)?, event.etag))
    }

    async fn write(
        &self,
        url: &str,
        ics: &str,
        base_etag: Option<&str>,
        create: bool,
    ) -> Result<Written, DavError> {
        self.save(url, ics, base_etag, create).await
    }

    async fn remove(&self, url: &str, base_etag: Option<&str>) -> Result<(), DavError> {
        self.take_out(url, base_etag).await
    }
}

fn state_of(newest: &Value) -> Option<String> {
    let count = newest.get("@odata.count")?.as_u64()?;
    let key = newest["value"][0]["changeKey"].as_str().unwrap_or("-");
    Some(format!("{count}:{key}"))
}
