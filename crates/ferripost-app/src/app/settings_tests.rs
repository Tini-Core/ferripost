//! What the settings store, and what they say when they can't.

use ferripost_core::AppEvent;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::{DbError, DbHandle};
use gpui::{Entity, TestAppContext, VisualTestContext};
use zeroize::Zeroizing;

use super::accounts::create_imap_account;
use super::caldav::sync_account_now;
use super::calendar_access::password_label;
use super::wiring_tests::{seed_calendar, seed_mail, test_services, test_shell};
use crate::settings_ui::{
    AccountAction, AiAction, CalendarAction, FerrisMode, SettingsAction, StyleAction,
};
use crate::shell::Shell;
use crate::views::ImapConnectForm;

fn emit(shell: &Entity<Shell>, cx: &mut VisualTestContext, action: SettingsAction) {
    let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
    settings.update(cx, |_, cx| cx.emit(action));
    cx.run_until_parked();
}

/// Takes the notice off the screen.
fn notice(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.update(cx, |shell, _| {
        shell.toasts.current.take().map(|toast| toast.text)
    })
}

fn setting(db: &DbHandle, key: &str) -> Option<String> {
    db.read_err(|conn| ferripost_db::repos::get_setting(conn, key))
        .expect("read")
}

fn refuse(db: &DbHandle, change: &str, table: &str) {
    let sql = format!(
        "CREATE TRIGGER refuse_{table} BEFORE {change} ON {table}
         BEGIN SELECT RAISE(ABORT, 'full'); END"
    );
    db.write(|tx| Ok(tx.execute_batch(&sql)?)).expect("trigger");
}

#[gpui::test]
fn a_setting_that_is_not_stored_says_so(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, ..) = seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    let actions = || {
        [
            SettingsAction::Style(StyleAction::SetLearn {
                account_id,
                enabled: false,
            }),
            SettingsAction::Style(StyleAction::SaveInstructions {
                account_id,
                instructions: "Short".to_owned(),
            }),
            SettingsAction::Account(AccountAction::SaveSignature {
                account_id,
                config_json: "{}".to_owned(),
                plaintext: "Lena".to_owned(),
            }),
            SettingsAction::Ai(AiAction::SwitchMode(FerrisMode::Off)),
            SettingsAction::Calendar(CalendarAction::SetTasksCalendar { calendar_id: None }),
        ]
    };
    let failed = t(
        shell.read_with(cx, |shell, cx| shell.state.read(cx).language),
        StringKey::ToastNotSaved,
    );
    notice(&shell, cx);
    for action in actions() {
        emit(&shell, cx, action);
        assert_ne!(notice(&shell, cx).as_deref(), Some(failed));
    }
    assert_eq!(setting(&db, "ai.enabled").as_deref(), Some("0"));

    refuse(&db, "INSERT", "settings");
    for (index, action) in actions().into_iter().enumerate() {
        emit(&shell, cx, action);
        assert_eq!(
            notice(&shell, cx).as_deref(),
            Some(failed),
            "action {index}"
        );
    }
}

#[gpui::test]
fn a_calendar_account_keeps_its_password_until_it_is_gone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_calendar(&db).expect("seed");
    let label = password_label(42);
    let secret = Zeroizing::new(b"synthetic".to_vec());
    services.vault().put(&label, secret).expect("password");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    let accounts = || -> i64 {
        db.read(|conn| Ok(conn.query_row("SELECT count(*) FROM cal_accounts", [], |r| r.get(0))?))
            .expect("count")
    };
    let has_password = || services.vault().get(&label).expect("vault").is_some();

    refuse(&db, "DELETE", "cal_accounts");
    emit(
        &shell,
        cx,
        SettingsAction::Calendar(CalendarAction::Remove { account_id: 42 }),
    );
    assert!(notice(&shell, cx).is_some());
    assert_eq!((accounts(), has_password()), (1, true));

    db.write(|tx| Ok(tx.execute_batch("DROP TRIGGER refuse_cal_accounts")?))
        .expect("allow");
    emit(
        &shell,
        cx,
        SettingsAction::Calendar(CalendarAction::Remove { account_id: 42 }),
    );
    assert_eq!((accounts(), has_password()), (0, false));
}

#[gpui::test]
fn the_calendar_chosen_for_tasks_gets_them(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_calendar(&db).expect("seed");
    db.write(|tx| {
        Ok(tx.execute_batch(
            "UPDATE cal_accounts SET home_url = 'http://127.0.0.1:1/home/';
             UPDATE calendars SET components = 'VEVENT,VTODO', url = 'http://127.0.0.1:1/home/work/';
             INSERT INTO tasks(source_kind,title,status,created_at) VALUES('manual','Plan','open',0);",
        )?)
    })
    .expect("task");
    let secret = Zeroizing::new(b"synthetic".to_vec());
    services
        .vault()
        .put(&password_label(42), secret)
        .expect("password");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    let uploads = || -> i64 {
        db.read(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM cal_pending_ops WHERE ics LIKE '%SUMMARY:Plan%'",
                [],
                |r| r.get(0),
            )?)
        })
        .expect("count")
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    // No server listens there. The upload stays queued.
    assert!(runtime.block_on(sync_account_now(&services, 42)).is_err());
    assert_eq!(uploads(), 0, "no calendar is chosen");
    emit(
        &shell,
        cx,
        SettingsAction::Calendar(CalendarAction::SetTasksCalendar {
            calendar_id: Some(7),
        }),
    );
    assert!(runtime.block_on(sync_account_now(&services, 42)).is_err());
    assert_eq!(uploads(), 1);

    notice(&shell, cx);
    services.events().publish(AppEvent::TasksSynced {
        kept_aside: vec!["Plan".to_owned()],
    });
    cx.run_until_parked();
    assert!(notice(&shell, cx).is_some_and(|text| text.contains("Plan")));
}

#[gpui::test]
fn a_name_or_address_that_is_taken_is_named_as_the_reason(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let first = services.account_records().expect("accounts").remove(0);
    let form = |name: &str, email: &str| ImapConnectForm {
        account_name: name.to_owned(),
        email: email.to_owned(),
        password: Zeroizing::new("synthetic".to_owned()),
        imap_host: "imap.example.invalid".to_owned(),
        imap_port: 993,
        smtp_host: "smtp.example.invalid".to_owned(),
        smtp_port: 465,
        sync_days: None,
    };
    let add = |name: &str, email: &str| create_imap_account(&services, &form(name, email));
    let taken = first.account_name.to_uppercase();
    let second = add("Second", "second@example.invalid").expect("a new account");
    assert!(matches!(
        add(&taken, "third@example.invalid"),
        Err(DbError::NameTaken)
    ));
    assert!(matches!(
        add("Third", &first.email),
        Err(DbError::EmailTaken)
    ));

    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    notice(&shell, cx);
    let rename = |name: &str| {
        SettingsAction::Account(AccountAction::Rename {
            account_id: second,
            name: name.to_owned(),
        })
    };
    emit(&shell, cx, rename(&taken));
    let language = shell.read_with(cx, |shell, cx| shell.state.read(cx).language);
    assert_eq!(
        notice(&shell, cx).as_deref(),
        Some(t(language, StringKey::AccountNameTaken))
    );
    emit(&shell, cx, rename("Renamed"));
    assert_eq!(notice(&shell, cx), None);
    let names = services.account_records().expect("accounts");
    assert!(
        names
            .iter()
            .any(|account| account.account_name == "Renamed")
    );
}

#[gpui::test]
fn a_mail_password_changes_only_once_it_is_accepted(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, ..) = seed_mail(&db).expect("seed");
    let label = super::accounts::password_label(account_id);
    let old = Zeroizing::new(b"synthetic-old".to_vec());
    services.vault().put(&label, old).expect("password");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
    let id = account_id.unsigned_abs();
    let stored = || {
        let password = services.vault().get(&label).expect("vault");
        String::from_utf8(password.expect("stored").to_vec()).expect("text")
    };
    let type_password = |cx: &mut VisualTestContext| {
        settings.update(cx, |view, cx| {
            view.reauth_pw_account = Some(id);
            view.reauth_pw_draft = Zeroizing::new("synthetic-new".to_owned());
            cx.notify();
        });
    };
    notice(&shell, cx);

    // Without a network nobody can check it. It stays in the form.
    type_password(cx);
    emit(
        &shell,
        cx,
        SettingsAction::Account(AccountAction::UpdatePassword {
            account_id,
            password: Zeroizing::new("synthetic-new".to_owned()),
        }),
    );
    assert_eq!(stored(), "synthetic-old");
    settings.read_with(cx, |view, _| {
        assert_eq!(view.reauth_pw_account, Some(id));
        assert_eq!(view.reauth_pw_draft.as_str(), "synthetic-new");
        assert!(view.reauth_error.as_ref().is_some_and(|(of, _)| *of == id));
        assert!(!view.reauth_checking);
    });
    assert_eq!(notice(&shell, cx), None);

    shell.update(cx, |shell, cx| {
        let password = Zeroizing::new("synthetic-new".to_owned());
        shell.password_checked(account_id, Ok(password), cx);
    });
    assert_eq!(stored(), "synthetic-new");
    settings.read_with(cx, |view, _| {
        assert_eq!(view.reauth_pw_account, None);
        assert!(view.reauth_pw_draft.is_empty());
        assert!(view.reauth_error.is_none());
    });
    let language = shell.read_with(cx, |shell, cx| shell.state.read(cx).language);
    let updated = t(language, StringKey::ToastCredUpdated);
    assert_eq!(notice(&shell, cx).as_deref(), Some(updated));
}

#[gpui::test]
fn signing_in_again_with_another_address_changes_nothing(cx: &mut TestAppContext) {
    use ferripost_mail::oauth::{OAuthEndpoints, PkceOAuthClient};
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, ..) = seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();
    let vault = services.vault().clone();
    let client = PkceOAuthClient::new(
        OAuthEndpoints::google(),
        "client".to_owned(),
        String::new(),
        vault,
    );
    let refresh = Zeroizing::new("synthetic".to_owned());
    let label = super::accounts::oauth_refresh_label(account_id);
    let has_token = || services.vault().get(&label).expect("vault").is_some();
    shell.read_with(cx, |shell, _| {
        let address = shell.accounts[0].email.to_uppercase();
        let other = shell
            .signed_in_again(account_id, &client, "other@example.com", &refresh)
            .expect_err("another account");
        assert!(other.en.contains("other@example.com"));
        assert!(!has_token());
        shell
            .signed_in_again(account_id, &client, &address, &refresh)
            .expect("the same account");
        assert!(has_token());
    });
}

#[gpui::test]
fn a_copied_signature_is_kept_and_goes_into_the_next_mail(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account_id, ..) = seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();
    let paste = |cx: &mut gpui::VisualTestContext, text: &str| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
        emit(
            &shell,
            cx,
            SettingsAction::Account(AccountAction::PasteSignature { account_id }),
        );
        cx.run_until_parked();
    };
    let stored = || setting(&db, &format!("sig.{account_id}"));
    let before = stored();
    paste(cx, " ");
    assert_eq!(
        stored(),
        before,
        "nothing replaces a signature with nothing"
    );

    paste(
        cx,
        "<p onclick=\"x()\"><b>Lena</b><br>Editor</p><img src=\"logo.png\">",
    );
    let config = ferripost_core::parse_signature_config(&stored().expect("stored"));
    assert_eq!(config.expect("config").own, "<p><b>Lena</b><br>Editor</p>");
    let missing = notice(&shell, cx).expect("notice");
    assert!(missing.contains('1'), "{missing}");

    let signature = shell.read_with(cx, |shell, _| {
        shell.load_signature_for_account(account_id, "")
    });
    let signature = signature.expect("signature");
    assert_eq!(signature.text(), "Lena\nEditor");
    assert!(signature.html().contains("<b>Lena</b>"));

    // A file works the same way.
    let file = dir.path().join("signature.html");
    std::fs::write(&file, "<i>Zo\u{eb}</i>").expect("file");
    let drop = AccountAction::DropSignatureFile {
        account_id,
        path: file,
    };
    emit(&shell, cx, SettingsAction::Account(drop));
    cx.run_until_parked();
    assert!(stored().expect("stored").contains("<i>Zo\u{eb}</i>"));
}
