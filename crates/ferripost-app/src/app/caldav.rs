//! Discover the account over the approved DAV origin before persisting anything.
use super::services::{LiveAppServices, dav_sq};
use crate::{
    settings_ui::{CalDavInput, CalDavRequest},
    shell::Shell,
};
use ferripost_core::{AppError, AppEvent, SecurityService};
use ferripost_dav::{
    calendar::{repo, sync},
    dav::{self, xml::ns},
};
use gpui::Context;
use rusqlite::params;
use zeroize::Zeroizing;

const DISCOVER: &str = r#"<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop>
<d:current-user-principal/><d:resourcetype/><c:calendar-home-set/><c:calendar-user-address-set/>
</d:prop></d:propfind>"#;

struct Discovery {
    server: String,
    home: String,
    principal: Option<String>,
    addresses: Vec<String>,
    auto_schedule: bool,
    calendars: sync::CalendarListOutcome,
}

async fn discover(input: &CalDavInput) -> Result<Discovery, AppError> {
    let server = input.server.trim();
    let server = if dav::discovery::looks_like_email(server) {
        server.split_once('@').ok_or(AppError::InvalidInput)?.1
    } else {
        server
    };
    let url = dav::parse_server_input(server).map_err(|_| AppError::InvalidInput)?;
    if url.query().is_some() || input.username.trim().is_empty() || input.password.is_empty() {
        return Err(AppError::InvalidInput);
    }
    let opts = dav::DavClientOptions::new(
        input.username.trim().into(),
        input.password.to_string(),
        url.as_str(),
    )
    .map_err(|_| AppError::InvalidInput)?;
    let client = dav::DavHttpClient::new(opts).map_err(|_| AppError::Unavailable)?;
    let probe = |address| dav::discovery::probe_discovery_start(&client, address, DISCOVER);
    let mut first = probe(url.as_str())
        .await
        .map_err(|_| AppError::Unavailable)?;
    if first.is_none() && url.path() == "/" {
        let known = url
            .join("/.well-known/caldav")
            .map_err(|_| AppError::InvalidInput)?;
        first = dav::discovery::probe_discovery_start(&client, known.as_str(), DISCOVER)
            .await
            .map_err(|_| AppError::Unavailable)?;
    }
    let principal = first.as_ref().and_then(|d| d.principal_url.clone());
    if let Some(principal) = &principal
        && !url::Url::parse(principal)
            .is_ok_and(|p| dav::same_origin(&url, &p) && p.query().is_none())
    {
        return Err(AppError::PolicyDenied);
    }
    let details = match principal.as_deref() {
        Some(principal) => probe(principal).await.map_err(|_| AppError::Unavailable)?,
        None => None,
    };
    let responses = details.iter().chain(first.iter());
    let home = responses
        .clone()
        .find_map(|d| {
            d.self_response
                .ok_prop_url(ns::CALDAV, "calendar-home-set", &d.base)
        })
        .unwrap_or_else(|| url.to_string());
    let home = dav::collection_url(&home).ok_or(AppError::InvalidInput)?;
    let target = url::Url::parse(&home).map_err(|_| AppError::InvalidInput)?;
    if !dav::same_origin(&url, &target) || target.query().is_some() {
        return Err(AppError::PolicyDenied);
    }
    let addresses = responses
        .filter_map(|d| {
            d.self_response
                .ok_prop(ns::CALDAV, "calendar-user-address-set")
        })
        .flat_map(|node| node.children_named(ns::DAV, "href"))
        .filter_map(|n| n.text_trimmed())
        .filter_map(ferripost_dav::calendar::mailto_address)
        .collect();
    let (calendars, caps) = tokio::join!(
        sync::list_calendars(&client, &home),
        client.options_request(&home)
    );
    let calendars = calendars.map_err(|_| AppError::Unavailable)?;
    if calendars.calendars().is_empty() {
        return Err(AppError::Unavailable);
    }
    let auto_schedule =
        caps.is_ok_and(|(dav, _)| dav.iter().any(|s| s == "calendar-auto-schedule"));
    Ok(Discovery {
        server: url.to_string(),
        home,
        principal,
        addresses,
        auto_schedule,
        calendars,
    })
}

fn store(
    services: &LiveAppServices,
    input: &CalDavInput,
    info: Discovery,
) -> Result<i64, AppError> {
    let user = input.username.trim();
    let url = url::Url::parse(&info.server).map_err(|_| AppError::InvalidInput)?;
    let name = if input.name.trim().is_empty() {
        url.host_str().ok_or(AppError::InvalidInput)?
    } else {
        input.name.trim()
    };
    let addresses = serde_json::to_string(&info.addresses).map_err(|_| AppError::InvalidInput)?;
    let mut stored = None;
    let mut stored_id = None;
    let result = services.db().write(|tx|{
        let id:i64=tx.query_row("INSERT INTO cal_accounts(name,server_url,home_url,principal_url,username,user_addresses,auto_schedule,state,created_at)
            SELECT ?8,?2,?3,?4,?1,?5,?6,'idle',?7 WHERE NOT EXISTS (SELECT 1 FROM cal_accounts WHERE home_url=?3 AND username=?1) RETURNING id",
            params![user,info.server,info.home,info.principal,addresses,info.auto_schedule,chrono::Utc::now().timestamp_millis(),name],|r|r.get(0))?;
        let account = repo::get_cal_account(tx,id).map_err(dav_sq)?.ok_or(rusqlite::Error::InvalidQuery)?;
        sync::apply_calendar_list(tx,&account,&info.calendars).map_err(dav_sq)?;
        let label = format!("cal-account:{id}:password");
        services.vault().put(&label,Zeroizing::new(input.password.as_bytes().to_vec())).map_err(|_|rusqlite::Error::InvalidQuery)?;
        stored=Some(label);
        stored_id=Some(id);
        Ok(())
    });
    if result.is_err()
        && let Some(label) = stored
    {
        let _ = services.vault().remove(&label);
    }
    result.map_err(|_| AppError::Unavailable)?;
    stored_id.ok_or(AppError::Unavailable)
}

/// Sync a single freshly-connected account immediately (push pending ops,
/// then pull), so a new connection shows its events without waiting for the
/// background tick. Mirrors the per-account step of the background sync.
pub(super) async fn sync_account_now(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<(), AppError> {
    let account = services
        .db()
        .read(|conn| repo::get_cal_account(conn, account_id).map_err(dav_sq))
        .map_err(|_| AppError::Unavailable)?
        .ok_or(AppError::Unavailable)?;
    let label = format!("cal-account:{account_id}:password");
    let password = super::background::vault_string(services, &label)?;
    let opts = dav::DavClientOptions::new(account.username.clone(), password, &account.server_url)
        .map_err(|_| AppError::Unavailable)?;
    let client = dav::DavHttpClient::new(opts).map_err(|_| AppError::Unavailable)?;
    let conn = services
        .db()
        .dedicated_connection()
        .map_err(|_| AppError::Unavailable)?;
    let now_ms = chrono::Local::now().timestamp_millis();
    sync::sync_account(&conn, &client, &account, false, now_ms)
        .await
        .map_err(|_| AppError::Unavailable)?;
    services.events().publish(AppEvent::CalendarsRefreshed);
    Ok(())
}

/// Maps a CalDAV discovery/store `AppError` to a descriptive localized message.
pub(super) fn describe_caldav_error(lang: ferripost_core::Language, err: &AppError) -> String {
    let de = lang == ferripost_core::Language::De;
    match err {
        AppError::User(u) => u.localized(lang).to_owned(),
        AppError::InvalidInput => {
            if de {
                "Ungültige Serveradresse (nur https:// oder lokaler Server erlaubt).".into()
            } else {
                "Invalid server address (only https:// or local server allowed).".into()
            }
        }
        AppError::PolicyDenied => {
            if de {
                "Verbindung durch Sicherheitsrichtlinie blockiert (Weiterleitung oder Nur-lokal-Modus).".into()
            } else {
                "Connection blocked by security policy (cross-origin redirect or Local-only mode)."
                    .into()
            }
        }
        AppError::Unavailable => {
            if de {
                "Server nicht erreichbar oder kein CalDAV-Kalender gefunden.".into()
            } else {
                "Server unreachable or no CalDAV calendars found.".into()
            }
        }
        _ => ferripost_core::i18n::t(lang, ferripost_core::i18n::StringKey::SyncFailed).to_owned(),
    }
}

impl Shell {
    pub(super) fn connect_caldav(&self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.settings,
            |shell, settings, event: &CalDavRequest, cx| {
                let (input, connect) = match event {
                    CalDavRequest::Connect(input) => (input.clone(), true),
                    CalDavRequest::Test(input) => (input.clone(), false),
                };
                let runtime = shell.services.tokio();
                settings.update(cx, |v, cx| {
                    let Some(form) = &mut v.caldav else { return };
                    if form.task.is_some() {
                        return;
                    }
                    let Some(runtime) = runtime else {
                        form.feedback = Some(Err(describe_caldav_error(
                            v.state.language,
                            &AppError::Unavailable,
                        )));
                        cx.notify();
                        return;
                    };
                    form.feedback = None;
                    let services = shell.services.clone();
                    let work = runtime.spawn(async move {
                        let result = discover(&input).await?;
                        Ok::<_, AppError>((input, result))
                    });
                    form.task = Some(cx.spawn(async move |settings, cx| {
                        // Keep the descriptive AppError instead of collapsing it.
                        let outcome = work.await.ok();
                        let _ = settings.update(cx, |v, cx| {
                            let Some(form) = &mut v.caldav else { return };
                            form.task = None;
                            match outcome {
                                Some(Ok((input, info)))
                                    if !services.lock_manager().is_locked() =>
                                {
                                    if !connect {
                                        // Test: report the calendars and surface
                                        // the auto_schedule capability.
                                        let calendars = info.calendars.calendars();
                                        let mut names = calendars
                                            .iter()
                                            .filter_map(|c| c.display_name.as_deref())
                                            .collect::<Vec<_>>()
                                            .join(" · ");
                                        if info.auto_schedule {
                                            let label = ferripost_core::i18n::t(
                                                v.state.language,
                                                ferripost_core::i18n::StringKey::CalScheduling,
                                            );
                                            names = format!("{names}  ·  {label}");
                                        }
                                        form.feedback = Some(Ok((calendars.len(), names)));
                                    } else {
                                        match store(&services, &input, info) {
                                            Ok(account_id) => {
                                                v.caldav = None;
                                                services
                                                    .events()
                                                    .publish(AppEvent::CalendarsRefreshed);
                                                // Trigger an immediate sync of the
                                                // new account instead of waiting for
                                                // the background tick. A dedicated
                                                // thread is used because the sync
                                                // holds a !Send &Connection across
                                                // awaits (same as the background
                                                // calendar stage).
                                                let sync_services = services.clone();
                                                super::background::spawn_dedicated(
                                                    "ferripost-caldav-connect",
                                                    move || async move {
                                                        if let Err(e) =
                                                            sync_account_now(&sync_services, account_id).await
                                                        {
                                                            eprintln!(
                                                                "ferripost caldav initial sync failed: {e:?}"
                                                            );
                                                        }
                                                    },
                                                );
                                            }
                                            Err(e) => {
                                                eprintln!("ferripost caldav store failed: {e:?}");
                                                form.feedback = Some(Err(describe_caldav_error(
                                                    v.state.language,
                                                    &e,
                                                )));
                                            }
                                        }
                                    }
                                }
                                Some(Err(e)) => {
                                    eprintln!("ferripost caldav discover failed: {e:?}");
                                    form.feedback =
                                        Some(Err(describe_caldav_error(v.state.language, &e)));
                                }
                                // None (join failed) or locked out.
                                _ => {
                                    form.feedback = Some(Err(describe_caldav_error(
                                        v.state.language,
                                        &AppError::Unavailable,
                                    )));
                                }
                            }
                            cx.notify();
                        });
                    }));
                    cx.notify();
                });
            },
        )
        .detach();
    }
}

/// Only a server advertising automatic scheduling (and not overridden to
/// `itip_sender = "ferripost"`) with an explicit calendar user address can
/// deliver invitations on our behalf.
pub(super) fn organizer(account: &repo::CalAccountRow) -> Option<String> {
    if !ferripost_dav::itip::server_sends_invitations(account) {
        return None;
    }
    own_address(account)
}

/// The account's first valid calendar-user address, regardless of
/// `auto_schedule`. Used as the event's ORGANIZER when Ferripost itself sends
/// the iMIP invitations (non-auto-schedule accounts).
pub(super) fn own_address(account: &repo::CalAccountRow) -> Option<String> {
    serde_json::from_str::<Vec<String>>(&account.user_addresses)
        .ok()?
        .into_iter()
        .map(|s| s.strip_prefix("mailto:").unwrap_or(&s).to_owned())
        .find(|email| valid_address(email))
}

fn valid_address(email: &str) -> bool {
    ferripost_core::EmailAddress::parse(email).is_ok()
        && !email.contains(['?', '#', ':', '\\', '%', '"'])
}

/// Add guests to a fresh event. When `organizer` is `Some`, it is set as the
/// ORGANIZER (server scheduling / Ferripost iMIP send as that address); when
/// `None`, only the ATTENDEE properties are added. Rejects duplicate or
/// injected addresses and events that already carry ORGANIZER/ATTENDEE.
pub(super) fn invite(ics: &str, organizer: Option<&str>, guests: &str) -> Result<String, AppError> {
    use ferripost_dav::calendar::{Property, parse_calendar, serialize_calendar};
    let mut root = parse_calendar(ics).map_err(|_| AppError::InvalidInput)?;
    let event = root
        .children_named_mut("VEVENT")
        .next()
        .ok_or(AppError::InvalidInput)?;
    if event.has_prop("ORGANIZER") || event.has_prop("ATTENDEE") {
        return Err(AppError::InvalidInput);
    }
    let mut seen = std::collections::HashSet::new();
    if let Some(org) = organizer {
        if !valid_address(org) {
            return Err(AppError::InvalidInput);
        }
        event.set_prop("ORGANIZER", &format!("mailto:{org}"));
        seen.insert(org.to_ascii_lowercase());
    }
    for address in guests.split([',', ';']).map(str::trim) {
        if address.is_empty() {
            continue;
        }
        if !valid_address(address) || !seen.insert(address.to_ascii_lowercase()) || seen.len() > 101
        {
            return Err(AppError::InvalidInput);
        }
        let mut prop = Property::new("ATTENDEE", &format!("mailto:{address}"));
        prop.set_param("PARTSTAT", "NEEDS-ACTION");
        prop.set_param("RSVP", "TRUE");
        event.add_prop(prop);
    }
    Ok(serialize_calendar(&root))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invitations_use_server_scheduling_and_reject_duplicates_and_injection() {
        let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:1\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let owner = "owner@example.invalid";
        let out =
            invite(ics, Some(owner), "one@example.invalid, two@example.invalid").expect("invite");
        assert_eq!(ferripost_dav::itip::attendee_addresses(&out).len(), 2);
        assert!(out.contains("RSVP=TRUE"));
        assert!(out.contains("ORGANIZER"));
        // Without an organizer (Ferripost iMIP), only attendees are added.
        let no_org = invite(ics, None, "one@example.invalid").expect("invite w/o organizer");
        assert_eq!(ferripost_dav::itip::attendee_addresses(&no_org).len(), 1);
        assert!(!no_org.contains("ORGANIZER"));
        for bad in [
            owner,
            "one@example.invalid, ONE@example.invalid",
            "one@example.invalid\r\nX:bad",
            "a@b?cc=x",
        ] {
            assert!(invite(ics, Some(owner), bad).is_err());
        }
    }
}

#[cfg(test)]
mod provisioning {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    #[tokio::test]
    async fn discovers_principal_home_calendars_and_scheduling_before_commit() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let (services, _, db) =
            crate::app::wiring_tests::test_services(&dir).expect("test services");
        let server = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", server.local_addr().expect("address"));
        let responder = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut socket, _) = server.accept().await.expect("accept");
                let mut first = String::new();
                BufReader::new(&mut socket)
                    .read_line(&mut first)
                    .await
                    .expect("request");
                let body = match first
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .as_slice()
                {
                    ["PROPFIND", "/"] => Some((
                        "/",
                        "<d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>",
                    )),
                    ["PROPFIND", "/principal/"] => Some((
                        "/principal/",
                        "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set><c:calendar-user-address-set><d:href>mailto:owner@example.invalid</d:href></c:calendar-user-address-set>",
                    )),
                    ["PROPFIND", "/home/"] => Some((
                        "/home/work/",
                        "<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Work</d:displayname>",
                    )),
                    ["OPTIONS", "/home/"] => None,
                    _ => panic!("unexpected DAV request"),
                };
                let (status, content) = if let Some((href, props)) = body {
                    (
                        "207 Multi-Status",
                        format!(
                            r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
                        ),
                    )
                } else {
                    ("200 OK", String::new())
                };
                socket.write_all(format!("HTTP/1.1 {status}\r\nDAV: 1, calendar-auto-schedule\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}",content.len()).as_bytes()).await.expect("reply");
            }
        });
        let input = CalDavInput {
            name: String::new(),
            server: base.clone(),
            username: "owner".into(),
            password: Zeroizing::new("synthetic".into()),
        };
        let result = discover(&input).await.expect("discover");
        responder.await.expect("mock DAV");
        assert_eq!(result.home, format!("{base}/home/"));
        store(&services, &input, result).expect("commit");
        db.read(|conn| {
            let account = repo::get_cal_account(conn, 1)
                .expect("read account")
                .expect("account");
            assert_eq!(
                organizer(&account).as_deref(),
                Some("owner@example.invalid")
            );
            assert_eq!(
                repo::list_calendars(conn, account.id)
                    .expect("list calendars")
                    .len(),
                1
            );
            Ok(())
        })
        .expect("verify discovery");
    }
}
