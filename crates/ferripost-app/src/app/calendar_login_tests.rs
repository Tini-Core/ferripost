//! What happens after the browser: with a stand-in for Microsoft.

use ferripost_db::vault::{MemoryVault, SecretVault};
use ferripost_mail::oauth::OAuthEndpoints;
use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use zeroize::Zeroizing;

use super::*;
use crate::app::caldav::sync_account_now;
use crate::app::calendar_access::secret_label;
use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
use crate::settings_ui::rows::SettingsPageId;
use crate::settings_ui::{CalendarAction, SettingsAction};
use crate::shell::ShellView;

const EMAIL: &str = "Synthetic@example.invalid";

fn signed_in(email: &str, refresh: &str) -> SignedIn {
    SignedIn {
        email: email.to_owned(),
        refresh: Zeroizing::new(refresh.to_owned()),
        access: Zeroizing::new("access".to_owned()),
        no_calendars: false,
        private_microsoft: false,
    }
}

/// Whether the body has arrived as well.
fn complete(request: &str) -> bool {
    let Some((head, body)) = request.split_once("\r\n\r\n") else {
        return false;
    };
    let mut lines = head.lines();
    let length = lines.find_map(|line| line.strip_prefix("content-length:"));
    body.len() >= length.map_or(0, |length| length.trim().parse().expect("length"))
}

/// Has one calendar without events.
async fn stand_in() -> String {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let home = format!("http://{}/v1.0/me/", server.local_addr().expect("address"));
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = server.accept().await {
            let mut request = String::new();
            while !complete(&request) {
                let mut part = vec![0; 8192];
                let read = socket.read(&mut part).await.expect("request");
                assert!(read > 0, "the request ends early");
                request += &String::from_utf8_lossy(&part[..read]).to_lowercase();
            }
            assert!(request.contains("authorization: bearer access"));
            let body = if request.starts_with("post") {
                r#"{"responses":[{"id":"0","status":200,"body":{"@odata.count":0,"value":[]}}]}"#
            } else {
                r#"{"value":[{"id":"C1","name":"Work","canEdit":true}]}"#
            };
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
            let answer = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            socket.write_all(answer.as_bytes()).await.expect("answer");
        }
    });
    home
}

fn client(vault: &Arc<dyn SecretVault>) -> PkceOAuthClient {
    let endpoints = OAuthEndpoints::microsoft_calendars();
    PkceOAuthClient::new(endpoints, "id".to_owned(), String::new(), vault.clone())
}

fn account(services: &LiveAppServices) -> CalAccountRow {
    stored_account(services, 1).expect("account")
}

#[tokio::test]
async fn a_microsoft_account_is_kept_with_its_calendars_and_contacts() {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    let (mail_account, ..) = seed_mail(&db).expect("seed");
    let home = stand_in().await;
    let provider = CalProvider::Microsoft;
    let found = find(provider, signed_in(EMAIL, "first"), &home).await;
    let found = found.expect("found");
    let client = client(services.vault());
    let keep = |name: &str| {
        let secret = NewSecret::Refresh(provider, &client, &found.signed_in.refresh);
        let contacts = found.contacts_home.as_deref();
        store(&services, name, EMAIL, &found.calendars, &secret, contacts)
    };
    assert_eq!(name_of(&services, provider, EMAIL), "Microsoft");
    assert_eq!(keep("Microsoft").expect("kept"), 1);
    assert_eq!(name_of(&services, provider, EMAIL), EMAIL);

    let kept = account(&services);
    assert_eq!((kept.provider, kept.auto_schedule), (provider, true));
    assert_eq!(kept.mail_account_id, Some(mail_account));
    let (calendars, contacts) = db
        .read(|conn| {
            let calendars = repo::list_calendars(conn, 1)?;
            let contacts = ferripost_dav::contacts::get_contacts_account(conn, 1)?;
            Ok((calendars, contacts))
        })
        .expect("read");
    assert_eq!(calendars.len(), 1);
    assert_eq!(calendars[0].components, "VEVENT", "no tasks there");
    assert!(contacts.expect("contacts").enabled);
    let label = secret_label(provider, 1);
    let refresh = || services.vault().get(&label).expect("vault").expect("token");
    assert_eq!(refresh().as_slice(), b"first");

    // The same account a second time changes nothing.
    let again = keep("Second").expect_err("known");
    assert_eq!(again.en, t(Language::En, StringKey::CalAlready));
    assert_eq!(refresh().as_slice(), b"first");

    // Signing in again only takes the account that is meant.
    let other = signed_in("other@example.invalid", "other");
    let error = keep_again(&services, 1, &client, &other).expect_err("wrong account");
    assert!(error.en.contains("other@example.invalid"));
    assert_eq!(refresh().as_slice(), b"first");
    db.write(|tx| Ok(repo::set_account_state(tx, 1, "needs-reauth", None)?))
        .expect("state");
    let same = signed_in("synthetic@EXAMPLE.invalid", "second");
    keep_again(&services, 1, &client, &same).expect("kept");
    assert_eq!(refresh().as_slice(), b"second");
    assert_eq!(account(&services).state, "idle");
}

#[tokio::test]
async fn an_account_that_cannot_be_stored_leaves_no_token_behind() {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    let home = stand_in().await;
    let provider = CalProvider::Microsoft;
    let found = find(provider, signed_in(EMAIL, "token"), &home).await;
    let found = found.expect("found");
    db.write(|tx| {
        Ok(tx.execute_batch(
            "CREATE TRIGGER refuse BEFORE INSERT ON calendars
             BEGIN SELECT RAISE(ABORT, 'full'); END",
        )?)
    })
    .expect("trigger");
    let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
    let client = client(&vault);
    let secret = NewSecret::Refresh(provider, &client, "token");
    store(&services, "Work", EMAIL, &found.calendars, &secret, None).expect_err("refused");
    assert!(services.calendar_accounts().expect("read").is_empty());
    let left = vault.get(&secret_label(provider, 1)).expect("vault");
    assert!(left.is_none());
}

fn seed_google(services: &LiveAppServices) {
    services
        .db()
        .write(|tx| {
            Ok(tx.execute_batch(
                "INSERT INTO cal_accounts(id, name, server_url, home_url, username, provider,
                     auto_schedule, itip_sender, created_at)
                 VALUES (1, 'Google', 'https://apidata.googleusercontent.com/caldav/v2/a/user',
                     'https://apidata.googleusercontent.com/caldav/v2/a/', 'a@example.invalid',
                     'google', 1, NULL, 0)",
            )?)
        })
        .expect("account");
}

/// The build of the tests knows no client, so nothing goes over the network.
#[tokio::test]
async fn an_account_without_a_sign_in_asks_for_one() {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, _) = test_services(&dir).expect("services");
    seed_google(&services);
    sync_account_now(&services, 1).await.expect("no failure");
    assert_eq!(account(&services).state, "needs-reauth");
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let at = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn the_settings_offer_the_sign_in_and_say_why_it_cannot_start(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _, db) = test_services(&dir).expect("services");
    // Without a mail account the onboarding is on top.
    seed_mail(&db).expect("seed");
    seed_google(&services);
    let label = secret_label(CalProvider::Google, 1);
    let secret = Zeroizing::new(b"token".to_vec());
    services.vault().put(&label, secret).expect("vault");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.simulate_resize(size(px(1200.), px(1600.)));
    shell.update(cx, |shell, cx| {
        shell.set_view(ShellView::Settings, cx);
        shell.hydrate_settings_panels(cx);
    });
    let view = shell.read_with(cx, |shell, _| shell.settings.clone());
    view.update(cx, |view, cx| {
        view.page = SettingsPageId::Calendar;
        cx.notify();
    });
    click(cx, "calendar-add");
    for button in ["calendar-google", "calendar-microsoft"] {
        click(cx, button);
        assert!(cx.debug_bounds("calendar-browser-problem").is_some());
        assert!(cx.debug_bounds("calendar-browser-waits").is_none());
    }
    view.update(cx, |view, cx| {
        let form = view.caldav.as_mut().expect("form");
        form.waits_for_browser(Ok(Task::ready(())));
        cx.notify();
    });
    click(cx, "calendar-browser-cancel");
    view.read_with(cx, |view, _| {
        assert!(view.caldav.as_ref().expect("form").task.is_none());
    });
    // There is no password to enter at Google.
    assert!(cx.debug_bounds("cal-reenter-1").is_none());
    click(cx, "cal-sign-in-1");
    view.read_with(cx, |view, _| {
        let account = &view.cal_account_cards[0];
        assert!(
            account
                .problem
                .as_ref()
                .expect("problem")
                .contains("Google")
        );
        assert!(view.cal_sign_in.is_none());
    });
    // Ferripost can't be chosen to send the invitations as well.
    click(cx, "inv-sender-ferripost-1");
    assert_eq!(account(&services).itip_sender, None);

    view.update(cx, |_, cx| {
        let remove = CalendarAction::Remove { account_id: 1 };
        cx.emit(SettingsAction::Calendar(remove));
    });
    cx.run_until_parked();
    assert!(services.calendar_accounts().expect("read").is_empty());
    assert!(services.vault().get(&label).expect("vault").is_none());
}
