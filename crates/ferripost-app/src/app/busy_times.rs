//! When the user and the guests of an event are busy.

use std::rc::Rc;
use std::sync::Arc;

use ferripost_core::{AppError, EmailAddress};
use ferripost_dav::itip;

use super::caldav::{sign_in_password, stored_account};
use super::services::{LiveAppServices, dav_sq};
use crate::calendar_ui::{BusyLoader, BusyQuery, BusyTimes};

const MAX_GUESTS: usize = 50;

/// Answers the questions of the event editor. The edited event itself does not
/// count as busy.
pub(super) fn busy_loader(services: &Arc<LiveAppServices>, edited: Option<i64>) -> BusyLoader {
    let services = Arc::clone(services);
    Rc::new(move |query, cx| {
        let services = Arc::clone(&services);
        cx.background_executor()
            .spawn(async move { load(services, query, edited).await })
    })
}

async fn load(
    services: Arc<LiveAppServices>,
    query: BusyQuery,
    edited: Option<i64>,
) -> Result<BusyTimes, AppError> {
    let input = itip::SelfBusyInput {
        range_start: query.start_utc,
        range_end: query.end_utc,
        exclude_object_id: edited,
    };
    let own = services
        .db()
        .read(|conn| {
            let mine = itip::my_addresses(conn).map_err(dav_sq)?;
            itip::self_busy(conn, &input, &mine)
        })
        .map_err(|_| AppError::Unavailable)?;
    let guests = match services.tokio() {
        Some(runtime) => runtime
            .spawn(async move { ask_server(&services, query).await })
            .await
            .ok()
            .flatten(),
        None => None,
    };
    Ok(BusyTimes {
        own,
        guests: guests.unwrap_or_default(),
    })
}

/// `None` when the server gives no information.
async fn ask_server(
    services: &LiveAppServices,
    query: BusyQuery,
) -> Option<std::collections::HashMap<String, Vec<itip::BusyInterval>>> {
    let account = stored_account(services, query.account_id).ok()?;
    let outbox = account.schedule_outbox_url.clone()?;
    let organizer = services
        .db()
        .read(|conn| itip::own_address_of(conn, &account))
        .ok()??;
    let password = sign_in_password(services, account.id)?;
    let request = itip::FreeBusyRequestOptions {
        organizer,
        attendees: query
            .guests
            .into_iter()
            .filter(|guest| EmailAddress::parse(guest).is_ok())
            .take(MAX_GUESTS)
            .collect(),
        range_start: query.start_utc,
        range_end: query.end_utc,
        uid: super::calendar::new_uid().ok()?,
        now_ms: chrono::Utc::now().timestamp_millis(),
    };
    let client = password.sign_in(&account).client(&outbox).ok()?;
    match itip::ask_free_busy(&client, &outbox, &request).await {
        Ok(busy) => Some(busy),
        Err(error) => {
            eprintln!("ferripost: the calendar server gives no free times: {error}");
            None
        }
    }
}
