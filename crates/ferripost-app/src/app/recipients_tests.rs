//! Addresses typed into the composer: suggestions, the matching sender, and
//! which mail gets encrypted. Keys are made here; nothing leaves this computer.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ferripost_core::{AppError, EmailAddress};
use ferripost_db::DbHandle;
use ferripost_db::vault::MemoryVault;
use ferripost_security::mail_security::OutgoingRecipients;
use ferripost_security::pgp::keystore::{MemoryPgpKeyStore, PgpKeyStore as _, generate_own_key};
use ferripost_security::pgp::lookup::{KeyLookupFetch, LookupResponse};
use gpui::{Entity, TestAppContext, VisualTestContext};
use rusqlite::params;

use super::wiring_tests::{seed_mail, test_services, test_shell};
use crate::composer::{Composer as _, EncryptionToggle, RecipientField, RecipientInput};
use crate::shell::Shell;

const LENA: &str = "lena@example.invalid";
const MIME: &[u8] = b"From: synthetic@example.invalid\r\nTo: lena@example.invalid\r\n\
Subject: Plan\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello\r\n";

/// The public key of somebody who is not on this computer.
fn public_key(address: &str) -> String {
    let store = MemoryPgpKeyStore::default();
    let vault = MemoryVault::default();
    generate_own_key(&store, &vault, None, None, address, SystemTime::now())
        .expect("key")
        .armored_public
}

fn meet(db: &DbHandle, account: i64, address: &str, name: &str, sent: i64) {
    db.write(|tx| {
        Ok(tx.execute(
            "INSERT INTO contact_stats(account_id,addr,display_name,sent_count,last_interaction)
             VALUES(?1,?2,?3,?4,5)",
            params![account, address, name, sent],
        )?)
    })
    .expect("contact");
}

fn second_account(db: &DbHandle) -> i64 {
    db.write(|tx| {
        Ok(tx.query_row(
            "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
             VALUES('work','work@example.invalid','imap','password','localhost',993,'localhost',465,1)
             RETURNING id",
            [],
            |row| row.get(0),
        )?)
    })
    .expect("account")
}

fn field(
    shell: &Entity<Shell>,
    which: RecipientField,
    cx: &mut VisualTestContext,
) -> Entity<RecipientInput> {
    shell.read_with(cx, |shell, cx| {
        shell.compose_sheet.read(cx).recipient_input(which)
    })
}

fn encryption(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Entity<EncryptionToggle> {
    shell.read_with(cx, |shell, cx| shell.compose_sheet.read(cx).encryption())
}

fn wait_for_plan(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

#[gpui::test]
fn typing_an_address_suggests_people_and_picks_the_sender(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let work = second_account(&db);
    meet(&db, work, LENA, "Lena Vogt", 4);
    let (shell, cx) = test_shell(cx, services);
    cx.run_until_parked();

    let to = field(&shell, RecipientField::To, cx);
    to.update(cx, |to, cx| to.set_text("vog", cx));
    cx.run_until_parked();
    let picked = to.update(cx, |to, cx| to.commit_active_suggestion(cx));
    assert!(picked, "the contact is found by name");
    cx.run_until_parked();
    to.read_with(cx, |to, _| assert_eq!(to.all_addresses(), [LENA]));
    shell.read_with(cx, |shell, cx| {
        let picker = shell.compose_sheet.read(cx).from_picker();
        assert_eq!(picker.read(cx).selected_id(), Some(work));
    });
}

#[gpui::test]
fn the_composer_shows_whether_the_mail_can_be_encrypted(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let (shell, cx) = test_shell(cx, services.clone());
    cx.run_until_parked();

    let toggle = encryption(&shell, cx);
    toggle.read_with(cx, |toggle, _| assert!(toggle.state().is_none()));
    let to = field(&shell, RecipientField::To, cx);
    to.update(cx, |to, cx| to.add_chip(LENA, cx));
    wait_for_plan(cx);
    toggle.read_with(cx, |toggle, _| {
        assert!(toggle.is_missing_any(&[LENA.to_owned()]));
        assert!(!toggle.blocks_send(), "a mail without a key goes out plain");
    });
    assert_eq!(
        services.pgp_key_store().list_own().expect("list").len(),
        1,
        "the account got its own key"
    );

    // Somebody else's key is kept but does not help.
    toggle.update(cx, |toggle, cx| {
        toggle.open_add_key(cx);
        toggle.set_armored_input(&public_key("tom@example.invalid"), cx);
        assert!(toggle.submit_add_key(cx));
    });
    wait_for_plan(cx);
    toggle.read_with(cx, |toggle, _| assert!(toggle.is_add_key_open()));

    toggle.update(cx, |toggle, cx| {
        toggle.set_armored_input(&public_key(LENA), cx);
        assert!(toggle.submit_add_key(cx));
    });
    wait_for_plan(cx);
    toggle.read_with(cx, |toggle, _| {
        assert!(!toggle.is_add_key_open());
        assert!(!toggle.is_missing_any(&[LENA.to_owned()]));
    });
}

#[test]
fn sending_follows_what_the_user_chose() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    seed_mail(&db).expect("seed");
    let account = services.account_records().expect("accounts").remove(0);
    let recipients = OutgoingRecipients {
        to: vec![EmailAddress::parse(LENA).expect("address")],
        cc: Vec::new(),
        bcc: Vec::new(),
    };
    let store = services.pgp_key_store().clone();
    ferripost_security::pgp::keystore::import_peer_key(
        store.as_ref(),
        &public_key(LENA),
        SystemTime::now(),
    )
    .expect("import");
    let send = |encrypt| {
        let sent = services
            .protect_outgoing(&account, &recipients, encrypt, MIME)
            .expect("wire");
        String::from_utf8_lossy(&sent.raw_bytes).into_owned()
    };

    let automatic = send(None);
    assert!(automatic.contains("BEGIN PGP MESSAGE"));
    let plain = send(Some(false));
    assert!(plain.contains("Hello"));
    assert!(plain.contains("Autocrypt: addr=synthetic@example.invalid"));

    let set = |key: &'static str, value: &'static str| {
        db.write(|tx| {
            Ok(tx.execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [key, value],
            )?)
        })
        .expect("setting");
    };
    set("pgp.encryptDefault", "0");
    set("pgp.autocrypt", "0");
    let quiet = send(None);
    assert!(quiet.contains("Hello"));
    assert!(!quiet.contains("Autocrypt:"));
    assert!(send(Some(true)).contains("BEGIN PGP MESSAGE"));
}

/// Records which addresses are asked for and never finds a key.
#[derive(Default)]
struct Nothing(Mutex<Vec<String>>);

impl KeyLookupFetch for Nothing {
    fn fetch(&self, url: &str) -> Result<LookupResponse, AppError> {
        self.0.lock().expect("lock").push(url.to_owned());
        Err(AppError::Unavailable)
    }
}

#[test]
fn keys_are_only_looked_up_when_the_settings_allow_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, ..) = seed_mail(&db).expect("seed");
    let asked = Arc::new(Nothing::default());
    *services.key_discovery.answers.lock().expect("lock") = Some(asked.clone());
    let plan = || {
        services
            .plan_encryption(
                account,
                "ferris@example.invalid".to_owned(),
                vec![LENA.to_owned()],
                None,
            )
            .expect("plan");
        std::mem::take(&mut *asked.0.lock().expect("lock"))
    };
    db.write(|tx| {
        Ok(tx.execute(
            "INSERT INTO settings(key,value) VALUES('pgp.keyLookup','off')
             ON CONFLICT(key) DO UPDATE SET value='off'",
            [],
        )?)
    })
    .expect("setting");
    assert!(plan().is_empty());
    db.write(|tx| {
        Ok(tx.execute(
            "UPDATE settings SET value='wkd' WHERE key='pgp.keyLookup'",
            [],
        )?)
    })
    .expect("setting");
    let local_only = |value: &'static str| {
        db.write(|tx| ferripost_db::repos::set_setting(tx, "privacy.localOnly", value))
            .expect("setting");
    };
    local_only("1");
    assert!(plan().is_empty(), "\"Local only\" lets nothing out");
    local_only("0");
    let urls = plan();
    assert!(!urls.is_empty());
    assert!(urls.iter().all(|url| url.contains("example.invalid")));
}
