//! Contacts and the people the user works with, as address books.

use rusqlite::{Connection, params};
use serde_json::Value;

use super::client::{GraphClient, segment};
use crate::calendar::tz::DAY_MS;
use crate::contacts::ParsedVCard;
use crate::contacts_sync::{
    COLLEAGUES_BOOK, ContactsSyncError, Listed, Listing, local_book, store_listing,
};
use crate::dav::DavError;

const FIELDS: &str =
    "id,changeKey,displayName,companyName,emailAddresses,mobilePhone,businessPhones,homePhones";
const MAX_COLLEAGUES: usize = 1_000;

struct Folder {
    url: String,
    name: String,
}

/// Fetches the address books that changed. Colleagues are asked for once a
/// day: the service works the list out from mails and meetings.
pub(crate) async fn sync_people(
    db: &Connection,
    graph: &GraphClient,
    account_id: i64,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    let home = graph.home();
    let mut folders = vec![Folder {
        url: format!("{home}contacts"),
        name: "Contacts".to_owned(),
    }];
    let list = format!("{home}contactFolders?$select=id,displayName&$top=100");
    let main = graph
        .read_json(&format!("{home}contacts?$select=parentFolderId&$top=1"))
        .await?;
    let main = main["value"][0]["parentFolderId"].as_str();
    graph
        .pages(&list, |folder| {
            let id = folder["id"].as_str().ok_or(DavError::InvalidAnswer)?;
            if Some(id) != main {
                folders.push(Folder {
                    url: format!("{home}contactFolders/{}/contacts", segment(id)),
                    name: folder["displayName"].as_str().unwrap_or("?").to_owned(),
                });
            }
            Ok(())
        })
        .await?;
    let urls: Vec<&str> = folders.iter().map(|folder| folder.url.as_str()).collect();
    db.execute(
        "DELETE FROM addressbooks
         WHERE account_id = ?1 AND url LIKE 'http%'
           AND url NOT IN (SELECT value FROM json_each(?2))",
        params![account_id, serde_json::json!(urls).to_string()],
    )?;
    let mut first_error = None;
    for folder in &folders {
        match sync_folder(db, graph, account_id, folder, now_ms).await {
            Err(ContactsSyncError::Dav(error)) if error.stops_sync() => return Err(error.into()),
            Err(error) => first_error = first_error.or(Some(error)),
            Ok(()) => {}
        }
    }
    match sync_colleagues(db, graph, account_id, now_ms).await {
        // The company does not want it, or the account has no colleagues.
        Err(ContactsSyncError::Dav(DavError::Http {
            status: 400..=404, ..
        })) => {}
        Err(error) => first_error = first_error.or(Some(error)),
        Ok(()) => {}
    }
    first_error.map_or(Ok(()), Err)
}

async fn sync_folder(
    db: &Connection,
    graph: &GraphClient,
    account_id: i64,
    folder: &Folder,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    let book = local_book(db, account_id, &folder.url)?;
    if book.as_ref().is_some_and(|book| !book.enabled) {
        return Ok(());
    }
    let newest = graph
        .read_json(&format!(
            "{}?$orderby=lastModifiedDateTime%20desc&$top=1&$count=true\
             &$select=id,changeKey,lastModifiedDateTime",
            folder.url
        ))
        .await?;
    let state = newest["@odata.count"].as_u64().map(|count| {
        let key = newest["value"][0]["changeKey"].as_str().unwrap_or("-");
        format!("{count}:{key}")
    });
    if state.is_some() && book.and_then(|book| book.sync_token) == state {
        return Ok(());
    }
    let mut people = Vec::new();
    graph
        .pages(
            &format!("{}?$select={FIELDS}&$top=500", folder.url),
            |contact| {
                let id = contact["id"].as_str().ok_or(DavError::InvalidAnswer)?;
                if let Some(card) = card_of(&contact) {
                    people.push(Listed {
                        id: id.to_owned(),
                        etag: contact["changeKey"].as_str().map(str::to_owned),
                        card: Some(card),
                    });
                }
                Ok(())
            },
        )
        .await?;
    let listing = Listing {
        people,
        complete: true,
        state,
    };
    store_listing(db, account_id, &folder.url, &folder.name, &listing, now_ms)
}

async fn sync_colleagues(
    db: &Connection,
    graph: &GraphClient,
    account_id: i64,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    let today = (now_ms / DAY_MS).to_string();
    if let Some(book) = local_book(db, account_id, COLLEAGUES_BOOK)?
        && (!book.enabled || book.sync_token.as_ref() == Some(&today))
    {
        return Ok(());
    }
    let mut people = Vec::new();
    let first = format!(
        "{}people?$top=250&$select=id,displayName,companyName,department,scoredEmailAddresses,phones",
        graph.home()
    );
    let mut next = Some(first);
    while let Some(url) = next.take().filter(|_| people.len() < MAX_COLLEAGUES) {
        let page = graph.read_json(&url).await?;
        let found = page["value"].as_array().ok_or(DavError::InvalidAnswer)?;
        people.extend(found.iter().filter_map(|person| {
            Some(Listed {
                id: person["id"].as_str()?.to_owned(),
                etag: None,
                card: Some(colleague_of(person)?),
            })
        }));
        if let Some(link) = page["@odata.nextLink"]
            .as_str()
            .filter(|_| !found.is_empty())
        {
            next = Some(graph.own_address(link.to_owned())?);
        }
    }
    // Nobody to show: no empty address book for a private account.
    if people.is_empty() && local_book(db, account_id, COLLEAGUES_BOOK)?.is_none() {
        return Ok(());
    }
    let listing = Listing {
        people,
        complete: true,
        state: Some(today),
    };
    store_listing(
        db,
        account_id,
        COLLEAGUES_BOOK,
        "Colleagues",
        &listing,
        now_ms,
    )
}

fn texts<'a>(list: &'a Value, field: Option<&'a str>) -> impl Iterator<Item = &'a str> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(move |item| match field {
            Some(field) => item[field].as_str(),
            None => item.as_str(),
        })
}

fn card_of(contact: &Value) -> Option<ParsedVCard> {
    let emails: Vec<&str> = texts(&contact["emailAddresses"], Some("address")).collect();
    let mut phones: Vec<(&str, &str)> = Vec::new();
    phones.extend(contact["mobilePhone"].as_str().map(|n| ("cell", n)));
    phones.extend(texts(&contact["businessPhones"], None).map(|n| ("work", n)));
    phones.extend(texts(&contact["homePhones"], None).map(|n| ("home", n)));
    ParsedVCard::of_person(
        contact["displayName"].as_str(),
        contact["companyName"].as_str(),
        &emails,
        &phones,
    )
}

fn colleague_of(person: &Value) -> Option<ParsedVCard> {
    let emails: Vec<&str> = texts(&person["scoredEmailAddresses"], Some("address")).collect();
    let phones: Vec<(&str, &str)> = person["phones"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|phone| {
            let kind = match phone["type"].as_str()? {
                "mobile" => "cell",
                "home" => "home",
                _ => "work",
            };
            Some((kind, phone["number"].as_str()?))
        })
        .collect();
    let org = person["department"]
        .as_str()
        .filter(|department| !department.is_empty())
        .or_else(|| person["companyName"].as_str());
    // Without an address there is nobody to write to.
    ParsedVCard::of_person(person["displayName"].as_str(), org, &emails, &phones)
        .filter(|card| !card.emails.is_empty())
}
