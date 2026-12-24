//! Connects calendar accounts, keeps them in sync and finds their address books.
use super::calendar_organizer::InvitationOutbox;
use super::services::LiveAppServices;
use crate::{
    settings_ui::{CalDavInput, CalDavRequest},
    shell::Shell,
};
use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, AppEvent, Language, UserFacingError};
use ferripost_dav::calendar::{repo, sync};
use ferripost_dav::contacts_sync;
use ferripost_dav::dav::{DavError, DavLocation, DavService, SignIn, find_service};
use ferripost_dav::vtodo;
use ferripost_db::DbError;
use gpui::Context;
use rusqlite::params;
use zeroize::Zeroizing;

/// Lets calendar changes start a sync at once and keeps two syncs of the
/// same data from running side by side.
#[derive(Default)]
pub(crate) struct CalendarSync {
    wanted: tokio::sync::Notify,
    running: tokio::sync::Mutex<()>,
}

impl CalendarSync {
    pub(crate) fn request(&self) {
        self.wanted.notify_one();
    }

    pub(super) async fn requested(&self) {
        self.wanted.notified().await;
    }
}

struct Discovery {
    location: DavLocation,
    auto_schedule: bool,
    calendars: sync::CalendarListOutcome,
}

async fn discover(input: &CalDavInput) -> Result<Discovery, DavError> {
    let sign_in = SignIn {
        username: input.username.trim(),
        password: &input.password,
    };
    if sign_in.username.is_empty() || sign_in.password.is_empty() {
        return Err(DavError::Auth);
    }
    let service = DavService::Calendars;
    find_service(
        service,
        &input.server,
        None,
        sign_in,
        async |location, client| {
            let (calendars, offers) = tokio::join!(
                sync::list_calendars(&client, &location.home),
                client.options_request(&location.home)
            );
            let calendars = calendars?;
            // An account may still be empty, but then the server knows the user.
            if calendars.calendars().is_empty() && location.principal.is_none() {
                return Ok(None);
            }
            Ok(Some(Discovery {
                auto_schedule: offers.is_ok_and(|(dav, _)| {
                    dav.iter().any(|offer| offer == "calendar-auto-schedule")
                }),
                location,
                calendars,
            }))
        },
    )
    .await
}

fn store(
    services: &LiveAppServices,
    input: &CalDavInput,
    info: Discovery,
) -> Result<i64, AppError> {
    let user = input.username.trim();
    let place = &info.location;
    let url = url::Url::parse(&place.server).map_err(|_| AppError::InvalidInput)?;
    let name = if input.name.trim().is_empty() {
        url.host_str().ok_or(AppError::InvalidInput)?
    } else {
        input.name.trim()
    };
    let addresses = serde_json::to_string(&place.addresses).map_err(|_| AppError::InvalidInput)?;
    let mut stored = None;
    let mut stored_id = None;
    let result = services.db().write(|tx|{
        let id:i64=tx.query_row("INSERT INTO cal_accounts(name,server_url,home_url,principal_url,username,user_addresses,auto_schedule,state,created_at,schedule_outbox_url)
            SELECT ?8,?2,?3,?4,?1,?5,?6,'idle',?7,?9 WHERE NOT EXISTS (SELECT 1 FROM cal_accounts WHERE home_url=?3 AND username=?1) RETURNING id",
            params![user,place.server,place.home,place.principal,addresses,info.auto_schedule,chrono::Utc::now().timestamp_millis(),name,place.schedule_outbox],|r|r.get(0))?;
        let account = repo::get_cal_account(tx,id)?.ok_or(DbError::NotFound("calendar account"))?;
        // The mail account of the same address sends the invitations.
        for address in ferripost_dav::itip::calendar_account_addresses(&account) {
            let linked = tx.execute(
                "UPDATE cal_accounts SET mail_account_id=(SELECT id FROM accounts WHERE lower(email)=?1)
                 WHERE id=?2 AND EXISTS (SELECT 1 FROM accounts WHERE lower(email)=?1)",
                params![address, id],
            )?;
            if linked > 0 {
                break;
            }
        }
        sync::apply_calendar_list(tx,&account,&info.calendars)?;
        let label = password_label(id);
        services.vault().put(&label,Zeroizing::new(input.password.as_bytes().to_vec()))?;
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

/// Vault label of the password of a calendar account.
pub(super) fn password_label(account_id: i64) -> String {
    format!("cal-account:{account_id}:password")
}

/// The password of a calendar account from the vault.
pub(super) struct SavedPassword(Zeroizing<String>);

impl SavedPassword {
    pub(super) fn sign_in<'a>(&'a self, account: &'a repo::CalAccountRow) -> SignIn<'a> {
        SignIn {
            username: &account.username,
            password: &self.0,
        }
    }
}

pub(super) fn sign_in_password(
    services: &LiveAppServices,
    account_id: i64,
) -> Option<SavedPassword> {
    let password = super::background::vault_string(services, &password_label(account_id)).ok()?;
    Some(SavedPassword(Zeroizing::new(password)))
}

pub(super) fn stored_account(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<repo::CalAccountRow, AppError> {
    services
        .db()
        .read(|conn| Ok(repo::get_cal_account(conn, account_id)?))
        .map_err(|_| AppError::Unavailable)?
        .ok_or(AppError::Unavailable)
}

/// Brings the tasks in step with the calendar chosen for them. `true` when
/// something waits for its upload.
fn reconcile_tasks(services: &LiveAppServices, account_id: i64, now_ms: i64) -> bool {
    let db = services.db();
    match db.write_err(|tx| vtodo::reconcile_account(tx, account_id, now_ms)) {
        Ok(None) => false,
        Ok(Some(result)) => {
            services.events().publish(AppEvent::TasksSynced {
                kept_aside: result.kept_aside,
            });
            result.queued
        }
        Err(error) => {
            eprintln!("ferripost: the tasks did not sync: {error}");
            false
        }
    }
}

/// Uploads changed tasks at once when a calendar is chosen for them.
pub(super) fn sync_tasks_soon(services: &LiveAppServices) {
    let chosen = services.db().read_err(vtodo::tasks_calendar);
    if matches!(chosen, Ok(Some(_))) {
        services.calendar_sync.request();
    }
}

/// Sends what is waiting for this account and then fetches what is new.
pub(super) async fn sync_account_now(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<(), AppError> {
    let _running = services.calendar_sync.running.lock().await;
    let account = stored_account(services, account_id)?;
    // Without a password there is nothing to try.
    let Some(password) = sign_in_password(services, account_id) else {
        return Ok(());
    };
    let client = password
        .sign_in(&account)
        .client(&account.home_url)
        .map_err(|_| AppError::Unavailable)?;
    let conn = services
        .db()
        .dedicated_connection()
        .map_err(|_| AppError::Unavailable)?;
    let now_ms = chrono::Local::now().timestamp_millis();
    // Nothing below returns early, so the end is always announced as well.
    services.events().publish(AppEvent::CalendarsSyncing);
    // Queues what changed here for the upload, then takes over what came back.
    reconcile_tasks(services, account_id, now_ms);
    let result = sync::sync_account(&conn, &client, &account, false, now_ms).await;
    if reconcile_tasks(services, account_id, now_ms) && result.is_ok() {
        services.calendar_sync.request();
    }
    // Also after a failure: what was uploaded before it is on the server.
    let outbox = InvitationOutbox(&services.outbox);
    let mailed = services
        .db()
        .write_err(|tx| ferripost_dav::itip::flush_itip_queue(tx, account_id, &outbox, now_ms));
    match mailed {
        Ok(0) => {}
        Ok(_) => services.outbox.wake(),
        Err(error) => eprintln!("ferripost: invitation mails are still waiting: {error}"),
    }
    let sign_in = password.sign_in(&account);
    let contacts = contacts_sync::sync_contacts(&conn, account_id, sign_in, now_ms).await;
    if let Err(error) = contacts {
        eprintln!("ferripost: the address books did not sync: {error}");
    }
    services.events().publish(AppEvent::CalendarsRefreshed);
    result.map(|_| ()).map_err(|_| AppError::Unavailable)
}

/// Signs in and counts the calendars.
pub(super) async fn test_account(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<usize, DavError> {
    let (account, password) = account_with_password(services, account_id)?;
    let client = password.sign_in(&account).client(&account.home_url)?;
    let found = sync::list_calendars(&client, &account.home_url).await?;
    Ok(found.calendars().len())
}

/// Looks for the address books of a calendar account and switches them on.
pub(super) async fn connect_contacts(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<(), DavError> {
    let (account, password) = account_with_password(services, account_id)?;
    let found = contacts_sync::find_address_books(
        &account.server_url,
        account.principal_url.as_deref(),
        password.sign_in(&account),
    )
    .await?;
    services
        .db()
        .write(|tx| Ok(contacts_sync::enable_contacts(tx, account_id, &found.home)?))
        .map_err(|_| DavError::NoService)
}

fn account_with_password(
    services: &LiveAppServices,
    account_id: i64,
) -> Result<(repo::CalAccountRow, SavedPassword), DavError> {
    let account = stored_account(services, account_id).map_err(|_| DavError::NoService)?;
    let password = sign_in_password(services, account_id).ok_or(DavError::Auth)?;
    Ok((account, password))
}

/// Why a calendar or address book server could not be used.
pub(super) fn describe_dav_error(lang: Language, error: &DavError) -> String {
    let key = match error {
        DavError::Auth => StringKey::DavErrSignIn,
        DavError::Url(_) => StringKey::DavErrAddress,
        DavError::MovedElsewhere(to) => {
            let host = to.host_str().unwrap_or_default();
            return fmt(lang, StringKey::DavErrMoved, &[("host", host)]);
        }
        DavError::Transport(_) | DavError::Timeout => StringKey::DavErrUnreachable,
        _ => StringKey::DavErrNotFound,
    };
    t(lang, key).to_owned()
}

impl Shell {
    /// Finds the address books of a calendar account, or forgets them.
    pub(super) fn set_contacts_sync(
        &mut self,
        account_id: i64,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if !enabled {
            let forgotten = self
                .services
                .db()
                .write(|tx| Ok(contacts_sync::disable_contacts(tx, account_id)?));
            if forgotten.is_err() {
                self.save_failed(cx);
            }
            self.hydrate_settings_panels(cx);
            return;
        }
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let services = self.services.clone();
        let work = runtime.spawn(async move { connect_contacts(&services, account_id).await });
        cx.spawn(async move |shell, cx| {
            let result = work.await;
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(Ok(())) => shell.services.calendar_sync.request(),
                    Ok(Err(error)) => {
                        let text = |lang| describe_dav_error(lang, &error);
                        let error = UserFacingError {
                            de: text(Language::De),
                            en: text(Language::En),
                        };
                        shell.show_error(&AppError::User(error), cx);
                    }
                    Err(_) => shell.read_failed(cx),
                }
                shell.hydrate_settings_panels(cx);
            });
        })
        .detach();
    }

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
                        form.feedback = Some(Err(t(v.state.language, StringKey::SyncFailed).to_owned()));
                        cx.notify();
                        return;
                    };
                    form.feedback = None;
                    let services = shell.services.clone();
                    let work = runtime.spawn(async move {
                        let result = discover(&input).await?;
                        Ok::<_, DavError>((input, result))
                    });
                    form.task = Some(cx.spawn(async move |settings, cx| {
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
                                                let text = t(v.state.language, StringKey::SyncFailed);
                                                form.feedback = Some(Err(text.to_owned()));
                                            }
                                        }
                                    }
                                }
                                Some(Err(e)) => {
                                    eprintln!("ferripost caldav discover failed: {e:?}");
                                    form.feedback =
                                        Some(Err(describe_dav_error(v.state.language, &e)));
                                }
                                // None (join failed) or locked out.
                                _ => {
                                    let text = t(v.state.language, StringKey::SyncFailed);
                                    form.feedback = Some(Err(text.to_owned()));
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
            loop {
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
                    _ => {
                        let gone = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        socket.write_all(gone).await.expect("reply");
                        continue;
                    }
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
        responder.abort();
        assert_eq!(result.location.home, format!("{base}/home/"));
        store(&services, &input, result).expect("commit");
        db.read(|conn| {
            let account = repo::get_cal_account(conn, 1)
                .expect("read account")
                .expect("account");
            assert_eq!(
                ferripost_dav::itip::own_address_of(conn, &account)
                    .expect("own address")
                    .as_deref(),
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
