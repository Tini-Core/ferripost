//! Keeps the address books of a calendar account in step with the server. They
//! are only read, with the sign-in of the calendar account.
//!
//! Google and Microsoft also know the people of the user's company. They are
//! kept as an address book with an address of its own.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::contacts::{
    ContactsError, ParsedVCard, get_contacts_account, parse_vcard, upsert_contact,
};
use crate::dav::discovery::MultigetOutcome;
use crate::dav::xml::{escape_xml, ns};
use crate::dav::{
    CollectOptions, DavError, DavHttpClient, DavLocation, DavService, EtagFallbackFuture,
    PROPFIND_ETAG, SignIn, SyncBatch, SyncError, XML_HEAD, collect_collection_changes,
    collection_url, extract_etag_entries, find_service, is_collection_unchanged, is_related_host,
    last_url_segment, multiget_resources, prop_etag, same_collection,
    supports_sync_collection_report,
};
use crate::google::GoogleClient;
use crate::microsoft::{GraphClient, sync_people};

/// The company directory of a Google account.
pub const DIRECTORY_BOOK: &str = "directory:google";
/// The people a Microsoft account works with.
pub const COLLEAGUES_BOOK: &str = "directory:microsoft";

/// Where the contacts of an account are.
#[derive(Clone, Copy)]
pub enum ContactsSource<'a> {
    CardDav(SignIn<'a>),
    Google(&'a GoogleClient),
    Microsoft(&'a GraphClient),
}

/// Cards beyond this are left out, so one address book cannot fill the disk.
const MAX_CONTACTS_PER_BOOK: usize = 50_000;
const BATCH: usize = 25;

const BOOKS: &str = "<d:propfind xmlns:d=\"DAV:\" xmlns:cs=\"http://calendarserver.org/ns/\">\
    <d:prop><d:resourcetype/><d:displayname/><cs:getctag/><d:sync-token/>\
    <d:supported-report-set/></d:prop></d:propfind>";

#[derive(Debug, thiserror::Error)]
pub enum ContactsSyncError {
    #[error(transparent)]
    Dav(#[from] DavError),
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error(transparent)]
    Contacts(#[from] ContactsError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
}

struct RemoteBook {
    url: String,
    name: String,
    ctag: Option<String>,
    sync_token: Option<String>,
    supports_sync: bool,
}

pub(crate) struct LocalBook {
    id: i64,
    ctag: Option<String>,
    pub sync_token: Option<String>,
    pub enabled: bool,
}

/// People from a service that has no vCards.
pub(crate) struct Listing {
    pub people: Vec<Listed>,
    /// Everybody is listed: who is missing is gone.
    pub complete: bool,
    /// What the service calls this state.
    pub state: Option<String>,
}

pub(crate) struct Listed {
    pub id: String,
    pub etag: Option<String>,
    /// `None`: deleted.
    pub card: Option<ParsedVCard>,
}

pub(crate) fn local_book(
    db: &Connection,
    account_id: i64,
    url: &str,
) -> rusqlite::Result<Option<LocalBook>> {
    db.query_row(
        "SELECT id, ctag, sync_token, enabled FROM addressbooks
         WHERE account_id = ?1 AND url = ?2",
        params![account_id, url],
        read_book,
    )
    .optional()
}

fn read_book(row: &rusqlite::Row<'_>) -> rusqlite::Result<LocalBook> {
    Ok(LocalBook {
        id: row.get("id")?,
        ctag: row.get("ctag")?,
        sync_token: row.get("sync_token")?,
        enabled: row.get("enabled")?,
    })
}

/// Takes over what a service listed, in an address book that is made for it.
pub(crate) fn store_listing(
    db: &Connection,
    account_id: i64,
    url: &str,
    name: &str,
    listing: &Listing,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    let tx = db.unchecked_transaction()?;
    let book = tx.query_row(
        "INSERT INTO addressbooks(account_id, url, display_name, supports_sync, enabled)
         VALUES (?1, ?2, ?3, 0, 1)
         ON CONFLICT(account_id, url) DO UPDATE SET display_name = excluded.display_name
         RETURNING id, ctag, sync_token, enabled",
        params![account_id, url, name],
        read_book,
    )?;
    // Switched off while the service was asked.
    if !book.enabled {
        return Ok(());
    }
    let mut known: HashMap<String, Option<String>> = tx
        .prepare("SELECT href, etag FROM dav_contacts WHERE addressbook_id = ?1")?
        .query_map([book.id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut count = known.len();
    let mut remove =
        tx.prepare("DELETE FROM dav_contacts WHERE addressbook_id = ?1 AND href = ?2")?;
    for person in &listing.people {
        let before = known.remove(&person.id);
        let Some(card) = &person.card else {
            remove.execute(params![book.id, person.id])?;
            continue;
        };
        if before.is_none() {
            if count >= MAX_CONTACTS_PER_BOOK {
                continue;
            }
            count += 1;
        } else if person.etag.is_some() && before.flatten() == person.etag {
            continue;
        }
        let etag = person.etag.as_deref();
        upsert_contact(&tx, book.id, &person.id, etag, card, None, now_ms)?;
    }
    if listing.complete {
        for gone in known.keys() {
            remove.execute(params![book.id, gone])?;
        }
    }
    drop(remove);
    tx.execute(
        "UPDATE addressbooks SET sync_token = ?1, last_sync = ?2 WHERE id = ?3",
        params![listing.state, now_ms, book.id],
    )?;
    tx.commit()?;
    Ok(())
}

/// Looks for the address books that belong to a calendar account.
pub async fn find_address_books(
    server: &str,
    principal: Option<&str>,
    sign_in: SignIn<'_>,
) -> Result<DavLocation, DavError> {
    find_service(
        DavService::AddressBooks,
        server,
        principal,
        sign_in,
        async |location, client| {
            let books = list_books(&client, &location.home).await?;
            Ok((!books.is_empty()).then_some(location))
        },
    )
    .await
}

/// Switches the address books of an account on, at the place they were found.
pub fn enable_contacts(db: &Connection, account_id: i64, home: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO contacts_accounts(account_id, enabled, home_url) VALUES (?1, 1, ?2)
         ON CONFLICT(account_id) DO UPDATE
           SET enabled = 1, home_url = excluded.home_url, error = NULL",
        params![account_id, home],
    )?;
    Ok(())
}

/// Switches them off and forgets their contacts.
pub fn disable_contacts(db: &Connection, account_id: i64) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM addressbooks WHERE account_id = ?1",
        [account_id],
    )?;
    db.execute(
        "DELETE FROM contacts_accounts WHERE account_id = ?1",
        [account_id],
    )?;
    Ok(())
}

/// Fetches what changed in the address books of an account. What goes wrong is
/// noted at the account.
pub async fn sync_contacts(
    db: &Connection,
    account_id: i64,
    source: ContactsSource<'_>,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    let state = get_contacts_account(db, account_id)?;
    let Some(home) = state.filter(|state| state.enabled).and_then(|s| s.home_url) else {
        return Ok(());
    };
    let result = match source {
        ContactsSource::CardDav(sign_in) => {
            sync_books(db, account_id, sign_in, &home, now_ms).await
        }
        ContactsSource::Google(google) => {
            let sign_in = SignIn::Token(google.token());
            let books = sync_books(db, account_id, sign_in, &home, now_ms).await;
            match books {
                Err(ContactsSyncError::Dav(error)) if error.stops_sync() => Err(error.into()),
                books => {
                    let directory = google.sync_directory(db, account_id, now_ms).await;
                    books.and(directory)
                }
            }
        }
        ContactsSource::Microsoft(graph) => sync_people(db, graph, account_id, now_ms).await,
    };
    match &result {
        Ok(()) => db.execute(
            "UPDATE contacts_accounts SET error = NULL, last_sync = ?1 WHERE account_id = ?2",
            params![now_ms, account_id],
        ),
        Err(error) => db.execute(
            "UPDATE contacts_accounts SET error = ?1 WHERE account_id = ?2",
            params![error.to_string(), account_id],
        ),
    }?;
    result
}

async fn sync_books(
    db: &Connection,
    account_id: i64,
    sign_in: SignIn<'_>,
    home: &str,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    let client = sign_in.client(home)?;
    let mut first_error = None;
    for (book, remote) in refresh_books(db, account_id, &client, home).await? {
        if !book.enabled {
            continue;
        }
        // The rest would only repeat a refused password.
        match sync_book(db, &client, &book, &remote, now_ms).await {
            Ok(()) => {}
            Err(ContactsSyncError::Dav(DavError::Auth)) => return Err(DavError::Auth.into()),
            Err(error) => first_error = first_error.or(Some(error)),
        }
    }
    first_error.map_or(Ok(()), Err)
}

async fn list_books(client: &DavHttpClient, home: &str) -> Result<Vec<RemoteBook>, DavError> {
    let answer = client.propfind(home, BOOKS, "1").await?;
    let home_url = url::Url::parse(home).map_err(|_| DavError::NoService)?;
    let books = answer.responses.iter().filter_map(|r| {
        let kind = r.ok_prop(ns::DAV, "resourcetype")?;
        kind.child(ns::CARDDAV, "addressbook")?;
        let url = collection_url(&r.url)?;
        let related = is_related_host(&home_url, &url::Url::parse(&url).ok()?);
        if !related || same_collection(&url, home) {
            return None;
        }
        Some(RemoteBook {
            name: r
                .ok_prop_text(ns::DAV, "displayname")
                .map_or_else(|| last_url_segment(&url, "Contacts"), str::to_owned),
            ctag: r.ok_prop_text(ns::CS, "getctag").map(str::to_owned),
            sync_token: r.ok_prop_text(ns::DAV, "sync-token").map(str::to_owned),
            supports_sync: supports_sync_collection_report(r),
            url,
        })
    });
    Ok(books.collect())
}

/// Takes over the server's list: new address books are on, vanished ones go.
async fn refresh_books(
    db: &Connection,
    account_id: i64,
    client: &DavHttpClient,
    home: &str,
) -> Result<Vec<(LocalBook, RemoteBook)>, ContactsSyncError> {
    let remote = list_books(client, home).await?;
    let tx = db.unchecked_transaction()?;
    // An empty answer is more likely a hiccup than the end of all contacts.
    if !remote.is_empty() {
        let urls: Vec<&str> = remote.iter().map(|book| book.url.as_str()).collect();
        tx.execute(
            "DELETE FROM addressbooks
             WHERE account_id = ?1 AND url LIKE 'http%'
               AND url NOT IN (SELECT value FROM json_each(?2))",
            params![account_id, serde_json::json!(urls).to_string()],
        )?;
    }
    let mut books = Vec::new();
    for book in remote {
        let local = tx.query_row(
            "INSERT INTO addressbooks(account_id, url, display_name, supports_sync, enabled)
             VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(account_id, url) DO UPDATE
               SET display_name = excluded.display_name, supports_sync = excluded.supports_sync
             RETURNING id, ctag, sync_token, enabled",
            params![account_id, book.url, book.name, book.supports_sync],
            read_book,
        )?;
        books.push((local, book));
    }
    tx.commit()?;
    Ok(books)
}

async fn sync_book(
    db: &Connection,
    client: &DavHttpClient,
    book: &LocalBook,
    remote: &RemoteBook,
    now_ms: i64,
) -> Result<(), ContactsSyncError> {
    if is_collection_unchanged(
        remote.ctag.as_deref(),
        remote.sync_token.as_deref(),
        book.ctag.as_deref(),
        book.sync_token.as_deref(),
    ) {
        return Ok(());
    }
    let options = CollectOptions {
        client,
        collection_url: &remote.url,
        supports_sync: remote.supports_sync,
        sync_token: book.sync_token.as_deref(),
        max_pages: 0,
    };
    let mut all = || -> EtagFallbackFuture<'_> {
        Box::pin(async {
            let answer = client.propfind(&remote.url, PROPFIND_ETAG, "1").await?;
            Ok(extract_etag_entries(&answer.responses, &remote.url))
        })
    };
    let changes = collect_collection_changes(&options, &mut || {}, &mut all).await?;

    let known: HashMap<String, Option<String>> = db
        .prepare("SELECT href, etag FROM dav_contacts WHERE addressbook_id = ?1")?
        .query_map([book.id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut room = MAX_CONTACTS_PER_BOOK.saturating_sub(known.len());
    let wanted: Vec<String> = changes
        .entries()
        .iter()
        .filter(|(href, etag)| match known.get(*href) {
            Some(local) => etag.is_none() || local != *etag,
            None => {
                let fits = room > 0;
                room = room.saturating_sub(1);
                fits
            }
        })
        .map(|(href, _)| href.clone())
        .collect();
    let cards = fetch_cards(client, &remote.url, &wanted).await?;

    let tx = db.unchecked_transaction()?;
    for (href, etag, text) in &cards.fetched {
        // A group or a broken card has nobody to suggest.
        if let Some(card) = parse_vcard(text) {
            let listed = changes.entries().get(href).cloned().flatten();
            let etag = etag.clone().or(listed);
            upsert_contact(
                &tx,
                book.id,
                href,
                etag.as_deref(),
                &card,
                Some(text),
                now_ms,
            )?;
        }
    }
    let mut delete =
        tx.prepare("DELETE FROM dav_contacts WHERE addressbook_id = ?1 AND href = ?2")?;
    let gone = known.keys().filter(|href| match &changes {
        SyncBatch::CompleteSnapshot { entries, .. } => !entries.contains_key(*href),
        _ => changes.tombstones().contains(*href),
    });
    for href in gone {
        delete.execute(params![book.id, href])?;
    }
    drop(delete);
    // Only a complete round may move on; else the missing cards never come.
    if changes.is_complete() && cards.is_complete(&wanted) {
        tx.execute(
            "UPDATE addressbooks SET ctag = ?1, sync_token = ?2 WHERE id = ?3",
            params![remote.ctag, changes.sync_token(), book.id],
        )?;
    }
    tx.execute(
        "UPDATE addressbooks SET last_sync = ?1 WHERE id = ?2",
        [now_ms, book.id],
    )?;
    tx.commit()?;
    Ok(())
}

type Card = (String, Option<String>, String);

async fn fetch_cards(
    client: &DavHttpClient,
    book_url: &str,
    hrefs: &[String],
) -> Result<MultigetOutcome<Card>, DavError> {
    multiget_resources(
        client,
        book_url,
        hrefs,
        BATCH,
        &|batch| {
            let hrefs: String = batch
                .iter()
                .map(|href| format!("<d:href>{}</d:href>", escape_xml(href)))
                .collect();
            format!(
                "{XML_HEAD}<card:addressbook-multiget xmlns:d=\"DAV:\" \
                 xmlns:card=\"urn:ietf:params:xml:ns:carddav\"><d:prop><d:getetag/>\
                 <card:address-data/></d:prop>{hrefs}</card:addressbook-multiget>"
            )
        },
        &|r| {
            let text = r.ok_prop_text(ns::CARDDAV, "address-data")?.to_owned();
            Some((r.href.clone(), (r.href.clone(), prop_etag(r), text)))
        },
        // Photos inside the cards can make an answer too large.
        true,
    )
    .await
}
