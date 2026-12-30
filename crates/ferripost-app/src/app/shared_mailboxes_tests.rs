//! Sender addresses and shared mailboxes, from the settings page to the
//! database and back.

use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos::{self, SharedRoot};
use ferripost_security::pgp::keystore::PgpKeyStore as _;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

use super::drafts_tests::{Desk, desk, payload};
use crate::settings_ui::rows::SettingsPageId;
use crate::settings_ui::{MailboxChoice, SettingsView, SharedOffer};
use crate::shell::{Shell, ShellView};

const INFO: &str = "info@example.invalid";

fn settings<'a>(
    desk: &Desk,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    Entity<SettingsView>,
    &'a mut VisualTestContext,
) {
    let (shell, cx) = desk.start(cx);
    cx.simulate_resize(size(px(1350.), px(2400.)));
    let view = shell.update(cx, |shell, cx| {
        shell.set_view(ShellView::Settings, cx);
        shell.settings.clone()
    });
    view.update(cx, |view, cx| {
        view.page = SettingsPageId::Accounts;
        cx.notify();
    });
    cx.run_until_parked();
    (shell, view, cx)
}

fn click(selector: String, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(Box::leak(selector.clone().into_boxed_str()));
    let bounds = bounds.unwrap_or_else(|| panic!("{selector} is not shown"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Types into a field and waits until it is saved.
fn fill(selector: String, text: &str, cx: &mut VisualTestContext) {
    click(selector, cx);
    cx.simulate_input(text);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

fn sender(desk: &Desk, address: Option<&str>) -> Option<(String, Option<String>)> {
    desk.db
        .read(|conn| repos::sender_of_mail(conn, desk.account, address))
        .expect("read")
        .map(|sender| (sender.email, sender.name))
}

fn found(root: &str, name: &str) -> MailboxChoice {
    let root = SharedRoot {
        path: root.to_owned(),
        delimiter: "/".to_owned(),
    };
    MailboxChoice::found(name.to_owned(), root)
}

#[gpui::test]
fn sender_addresses_are_added_named_and_removed(cx: &mut TestAppContext) {
    let desk = desk();
    let account = desk.account;
    let (shell, _, cx) = settings(&desk, cx);
    let named = |address: &str, name: &str| Some((address.to_owned(), Some(name.to_owned())));

    fill(format!("sender-name-own-{account}"), "Ada Linden", cx);
    assert_eq!(
        sender(&desk, None),
        named("synthetic@example.invalid", "Ada Linden")
    );

    // The address has the keyboard right away.
    click(format!("sender-add-{account}"), cx);
    cx.simulate_input("sales");
    click("sender-save".to_owned(), cx);
    assert!(cx.debug_bounds("sender-error").is_some(), "no address yet");
    cx.simulate_input("@example.invalid");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Without a name of its own it goes out with that of the account.
    let sales = Some("Sales@example.invalid");
    assert_eq!(
        sender(&desk, sales),
        named("sales@example.invalid", "Ada Linden")
    );
    let picker = shell.read_with(cx, |shell, _| shell.senders());
    assert_eq!(picker.len(), 2, "the composer offers it");

    let id = shell.read_with(cx, |shell, _| shell.sender_addresses[0].id);
    fill(format!("sender-name-{id}"), "Linden Sales", cx);
    assert_eq!(
        sender(&desk, sales),
        named("sales@example.invalid", "Linden Sales")
    );
    click(format!("sender-remove-{id}"), cx);
    assert_eq!(sender(&desk, sales), None);
    assert_eq!(shell.read_with(cx, |shell, _| shell.senders().len()), 1);
}

#[gpui::test]
fn a_shared_mailbox_is_added_and_goes_with_its_account(cx: &mut TestAppContext) {
    let desk = desk();
    let account = desk.account;
    let (shell, view, cx) = settings(&desk, cx);
    click(format!("shared-find-{account}"), cx);
    view.update(cx, |view, cx| {
        let both = vec![
            found("Shared/info", "info"),
            found("Shared/ben", "ben@example.invalid"),
        ];
        view.shared_found(account.unsigned_abs(), Ok(both), cx);
    });
    cx.run_until_parked();

    // The server does not say which address the mailbox has, so nothing is
    // guessed.
    click("shared-add-0".to_owned(), cx);
    assert_eq!(shell.read_with(cx, |shell, _| shell.accounts.len()), 1);
    fill("shared-address-0".to_owned(), INFO, cx);
    click("shared-add-0".to_owned(), cx);
    let info = shell.read_with(cx, |shell, _| shell.accounts[1].clone());
    assert_eq!(
        (info.email.as_str(), info.account_name.as_str()),
        (INFO, "info")
    );
    assert_eq!(info.login_id(), account);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.path_in_mailbox(info.id, "Shared/info"), "INBOX");
        assert_eq!(
            shell.path_in_mailbox(info.id, "Shared/info/Offers"),
            "Offers"
        );
        assert_eq!(shell.path_in_mailbox(account, "Shared/x"), "Shared/x");
    });
    view.read_with(cx, |view, _| {
        let [owner, shared] = view.state.accounts.as_slice() else {
            panic!("two accounts");
        };
        assert_eq!(owner.opens, [INFO]);
        assert_eq!(shared.login.as_deref(), Some("synthetic@example.invalid"));
        assert_eq!(shared.shared_offer, SharedOffer::None);
    });
    // It has no password of its own that could be asked for.
    view.update(cx, |view, cx| {
        view.state.expert = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("credentials-1").is_some());
    let own = format!("credentials-{}", info.id);
    assert!(cx.debug_bounds(Box::leak(own.into_boxed_str())).is_none());

    // What waits in its outbox becomes a draft, like with any account.
    let queued = serde_json::to_string(&payload("Offer")).expect("json");
    desk.db
        .write_err(|tx| repos::enqueue_outbox(tx, info.id, &queued, i64::MAX / 2, "<o@x>"))
        .expect("queued");
    shell.update(cx, |shell, cx| shell.disconnect_account(account, cx));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |shell, _| shell.accounts.is_empty()));
    assert_eq!(desk.texts(), ["text of Offer"]);
}

#[gpui::test]
fn a_failed_search_says_so(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, view, cx) = settings(&desk, cx);
    // Nothing is connected in a test.
    click(format!("shared-find-{}", desk.account), cx);
    let language = shell.read_with(cx, |shell, cx| shell.state.read(cx).language);
    let failed = view.read_with(cx, |view, _| view.shared_failure().map(str::to_owned));
    assert_eq!(
        failed.as_deref(),
        Some(t(language, StringKey::AccountServerFailed))
    );
}

/// Everyone who reads the mailbox has to be able to read the answers.
#[gpui::test]
fn a_shared_mailbox_gets_no_key_of_one_person(cx: &mut TestAppContext) {
    let desk = desk();
    let info = repos::NewSharedMailbox {
        login_id: desk.account,
        email: INFO.to_owned(),
        account_name: "Info".to_owned(),
        root: None,
        created_at: 0,
    };
    let info = desk.db.write(|tx| repos::add_shared_mailbox(tx, &info));
    let info = info.expect("added");
    let (shell, cx) = desk.start(cx);
    let services = shell.read_with(cx, |shell, _| shell.services.clone());
    let keys_after = |account, from: &str| {
        let to = vec!["lena@example.invalid".to_owned()];
        services
            .plan_encryption(account, from.to_owned(), to, None)
            .expect("plan");
        services.pgp_key_store().list_own().expect("keys").len()
    };
    assert_eq!(keys_after(info, INFO), 0);
    assert_eq!(keys_after(desk.account, "synthetic@example.invalid"), 1);
}
