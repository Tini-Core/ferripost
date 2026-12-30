//! What Google offers beside CalDAV and CardDAV: free times of colleagues and
//! the directory of the company. Calendars and contacts themselves go through
//! the same code as those of any other server.

use std::collections::HashMap;

use rusqlite::Connection;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::calendar::tz::{Zone, parse_wall_iso};
use crate::contacts::ParsedVCard;
use crate::contacts_sync::{
    ContactsSyncError, DIRECTORY_BOOK, Listed, Listing, local_book, store_listing,
};
use crate::dav::{DavClientOptions, DavCredentials, DavError, DavHttpClient, DavRequestInit};
use crate::itip::{BusyInterval, BusyType, merge_busy};

/// CalDAV address of the user's account.
pub fn principal_url(email: &str) -> String {
    let email = percent_encoding::utf8_percent_encode(email, percent_encoding::NON_ALPHANUMERIC);
    format!("https://{CALENDAR_HOST}/caldav/v2/{email}/user")
}

pub(crate) fn is_calendar_host(url: &url::Url) -> bool {
    url.host_str() == Some(CALENDAR_HOST)
}

/// Where the address books are found.
pub const CONTACTS_URL: &str = "https://www.googleapis.com/.well-known/carddav";
const CALENDAR_HOST: &str = "apidata.googleusercontent.com";
const CALENDAR_API: &str = "https://www.googleapis.com/calendar/v3/";
const PEOPLE_API: &str = "https://people.googleapis.com/v1/";

const PEOPLE: usize = 50;
const MAX_PAGES: usize = 200;

pub struct GoogleClient {
    token: Zeroizing<String>,
    calendar_api: String,
    people_api: String,
}

impl GoogleClient {
    pub fn new(token: &str) -> Self {
        Self::at(token, CALENDAR_API, PEOPLE_API)
    }

    /// For tests: the same with other addresses.
    pub fn at(token: &str, calendar_api: &str, people_api: &str) -> Self {
        Self {
            token: Zeroizing::new(token.to_owned()),
            calendar_api: calendar_api.to_owned(),
            people_api: people_api.to_owned(),
        }
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    async fn ask(&self, method: &str, url: &str, body: Option<&Value>) -> Result<Value, DavError> {
        let credentials = DavCredentials::Token(self.token.clone());
        let client = DavHttpClient::new(DavClientOptions::signed_in(credentials, url)?)?;
        let init = DavRequestInit {
            headers: body
                .map(|_| ("content-type".to_owned(), "application/json".to_owned()))
                .into_iter()
                .collect(),
            body: body.map(|body| body.to_string().into_bytes()),
            depth: None,
        };
        let answer = client.request(method, url, &init).await?;
        serde_json::from_slice(&answer.body).map_err(|_| DavError::InvalidAnswer)
    }

    /// People whose calendar the user may not see are missing in the answer.
    pub async fn free_busy(
        &self,
        people: &[String],
        start_utc: i64,
        end_utc: i64,
    ) -> Result<HashMap<String, Vec<BusyInterval>>, DavError> {
        let time = |ms: i64| format!("{}Z", Zone::utc().utc_to_wall(ms).to_iso_string());
        let url = format!("{}freeBusy", self.calendar_api);
        let mut found = HashMap::new();
        for people in people.chunks(PEOPLE) {
            let items: Vec<Value> = people.iter().map(|person| json!({"id": person})).collect();
            let body = json!({
                "timeMin": time(start_utc), "timeMax": time(end_utc), "items": items,
            });
            let answer = self.ask("POST", &url, Some(&body)).await?;
            for (person, times) in answer["calendars"].as_object().into_iter().flatten() {
                if times["errors"].as_array().is_some_and(|e| !e.is_empty()) {
                    continue;
                }
                let busy = times["busy"].as_array().into_iter().flatten();
                let busy = busy
                    .filter_map(|time| {
                        Some(BusyInterval {
                            start_utc: utc_ms(time["start"].as_str()?)?,
                            end_utc: utc_ms(time["end"].as_str()?)?,
                            busy_type: BusyType::Busy,
                        })
                    })
                    .collect();
                found.insert(person.to_lowercase(), merge_busy(busy));
            }
        }
        Ok(found)
    }

    /// Fetches what changed in the directory of the company. A private account
    /// has none.
    pub(crate) async fn sync_directory(
        &self,
        db: &Connection,
        account_id: i64,
        now_ms: i64,
    ) -> Result<(), ContactsSyncError> {
        let book = local_book(db, account_id, DIRECTORY_BOOK)?;
        if book.as_ref().is_some_and(|book| !book.enabled) {
            return Ok(());
        }
        let known = book.and_then(|book| book.sync_token);
        let refused = |error: &DavError| matches!(error.status(), Some(400..=410));
        let listing = match self.directory(known.as_deref()).await {
            // The state is too old: everybody again.
            Err(error) if known.is_some() && refused(&error) => self.directory(None).await,
            listing => listing,
        };
        match listing {
            Ok(listing) => store_listing(
                db,
                account_id,
                DIRECTORY_BOOK,
                "Company directory",
                &listing,
                now_ms,
            ),
            Err(error) if refused(&error) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn directory(&self, state: Option<&str>) -> Result<Listing, DavError> {
        let mut query = "people:listDirectoryPeople?sources=DIRECTORY_SOURCE_TYPE_DOMAIN_PROFILE\
             &sources=DIRECTORY_SOURCE_TYPE_DOMAIN_CONTACT\
             &readMask=names,emailAddresses,phoneNumbers,organizations,metadata\
             &pageSize=1000&requestSyncToken=true"
            .to_owned();
        let encoded = |value: &str| {
            percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
                .to_string()
        };
        if let Some(state) = state {
            query.push_str(&format!("&syncToken={}", encoded(state)));
        }
        let mut people = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = page_token
                .take()
                .map(|token| format!("&pageToken={}", encoded(&token)))
                .unwrap_or_default();
            let url = format!("{}{query}{page}", self.people_api);
            let answer = self.ask("GET", &url, None).await?;
            for person in answer["people"].as_array().into_iter().flatten() {
                let Some(id) = person["resourceName"].as_str() else {
                    return Err(DavError::InvalidAnswer);
                };
                let deleted = person["metadata"]["deleted"] == Value::Bool(true);
                people.push(Listed {
                    id: id.to_owned(),
                    etag: person["etag"].as_str().map(str::to_owned),
                    card: if deleted { None } else { card_of(person) },
                });
            }
            page_token = answer["nextPageToken"]
                .as_str()
                .filter(|token| !token.is_empty())
                .map(str::to_owned);
            if page_token.is_none() {
                return Ok(Listing {
                    people,
                    complete: state.is_none(),
                    state: answer["nextSyncToken"].as_str().map(str::to_owned),
                });
            }
        }
        Err(DavError::ResponseTooLarge)
    }
}

/// `2027-06-25T10:00:00Z` or with an offset.
fn utc_ms(time: &str) -> Option<i64> {
    if let Some(utc) = time.strip_suffix('Z') {
        return Some(parse_wall_iso(utc.split('.').next()?)?.as_utc_ms());
    }
    let time = chrono::DateTime::parse_from_rfc3339(time).ok()?;
    Some(time.timestamp_millis())
}

fn card_of(person: &Value) -> Option<ParsedVCard> {
    let list = |name: &str| person[name].as_array().into_iter().flatten();
    let emails: Vec<&str> = list("emailAddresses")
        .filter_map(|email| email["value"].as_str())
        .collect();
    let phones: Vec<(&str, &str)> = list("phoneNumbers")
        .filter_map(|phone| {
            let kind = match phone["type"].as_str() {
                Some("mobile" | "workMobile") => "cell",
                Some("home") => "home",
                _ => "work",
            };
            Some((kind, phone["value"].as_str()?))
        })
        .collect();
    let org = list("organizations").next().and_then(|org| {
        let field = |name: &str| org[name].as_str().filter(|text| !text.is_empty());
        field("department").or_else(|| field("name"))
    });
    let name = list("names").next();
    let name = name.and_then(|name| name["displayName"].as_str());
    ParsedVCard::of_person(name, org, &emails, &phones).filter(|card| !card.emails.is_empty())
}
