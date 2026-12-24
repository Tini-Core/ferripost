use super::*;
use crate::app::wiring_tests::{seed_mail, test_services};
use ferripost_security::pgp::keystore;
use ferripost_security::pgp::outgoing::build_encrypted_mail;

const MIXED: &[u8] = b"From: Ferris <ferris@example.invalid>\r\n\
To: Me <synthetic@example.invalid>\r\n\
Reply-To: list@example.invalid\r\n\
Subject: Wintergarten planning\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"outer\"\r\n\r\n\
--outer\r\nContent-Type: multipart/related; boundary=\"inner\"\r\n\r\n\
--inner\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
<p>See the plan <img src=\"cid:plan@x\"></p>\r\n\
--inner\r\nContent-Type: image/png; name=\"plan.png\"\r\nContent-ID: <plan@x>\r\n\
Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n\
--inner--\r\n\
--outer\r\nContent-Type: application/pdf; name=\"offer.pdf\"\r\n\
Content-Disposition: attachment; filename=\"offer.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQ=\r\n\
--outer--\r\n";

fn text<T: rusqlite::types::FromSql>(services: &LiveAppServices, sql: &str, id: i64) -> T {
    services
        .db()
        .read(|conn| Ok(conn.query_row(sql, [id], |row| row.get(0))?))
        .expect("query")
}

#[test]
fn a_fetched_mail_is_stored_with_text_headers_and_attachments() {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, _db) = test_services(&dir).expect("services");
    let (_, _, id) = seed_mail(services.db()).expect("mail");
    store_raw_mail(&services, id, MIXED).expect("store");

    let state: String = text(
        &services,
        "SELECT body_state FROM messages WHERE id = ?1",
        id,
    );
    assert_eq!(state, "full");
    let html: String = text(
        &services,
        "SELECT html_raw FROM message_bodies WHERE message_id = ?1",
        id,
    );
    assert!(html.contains("See the plan"));
    let headers = services
        .db()
        .read_err(|conn| repos::get_message_header_details(conn, id))
        .expect("read")
        .expect("headers");
    assert!(headers.reply_to_json.contains("list@example.invalid"));
    assert!(headers.raw_headers.starts_with("From: Ferris"));
    let names: String = text(
        &services,
        "SELECT group_concat(filename, ' ') FROM attachments WHERE message_id = ?1",
        id,
    );
    assert_eq!(names, "plan.png offer.pdf");
    assert!(
        services
            .db()
            .read(|conn| Ok(has_inline_images(conn, id)?))
            .expect("read")
    );
}

/// A mail to the user, encrypted with OpenPGP, and a backup of the key.
fn encrypted_mail() -> (Vec<u8>, String, zeroize::Zeroizing<String>) {
    let sender = keystore::MemoryPgpKeyStore::new();
    let now = SystemTime::now();
    let vault = ferripost_db::vault::MemoryVault::default();
    let own = keystore::generate_own_key(
        &sender,
        &vault,
        None,
        Some("Me"),
        "synthetic@example.invalid",
        now,
    )
    .expect("key");
    let (secret, passphrase) = keystore::unlocked_own_keys(&sender, &vault)
        .expect("keys")
        .into_iter()
        .next()
        .expect("secret key");
    let recipient = keystore::parse_public_key(own.armored_public.as_bytes()).expect("public");
    let inner = b"From: Me <synthetic@example.invalid>\r\nTo: synthetic@example.invalid\r\n\
Subject: The real subject\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThe secret text.\r\n";
    let mail =
        build_encrypted_mail(inner, &[recipient], &secret, &passphrase, false, None).expect("mail");
    let (backup, code) =
        keystore::export_own_key_backup(&sender, &vault, &own.fingerprint, now).expect("backup");
    (mail, backup, code)
}

#[test]
fn encrypted_mail_that_cannot_be_opened_is_read_again_after_a_key_arrives() {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (_, _, id) = seed_mail(&db).expect("mail");
    let (raw, backup, code) = encrypted_mail();
    store_raw_mail(&services, id, &raw).expect("store");
    let decryption = "SELECT decryption FROM message_security WHERE message_id = ?1";
    assert_eq!(text::<String>(&services, decryption, id), "failed");
    // The ciphertext never ends up where the text should be.
    let body: Option<String> = text(
        &services,
        "SELECT text_plain FROM message_bodies WHERE message_id = ?1",
        id,
    );
    assert!(!body.unwrap_or_default().contains("BEGIN PGP"));

    let queued = db.write_err(repos::retry_undecrypted_mail).expect("retry");
    assert_eq!(queued, 1);
    let state: String = text(
        &services,
        "SELECT body_state FROM messages WHERE id = ?1",
        id,
    );
    assert_eq!(state, "none");

    keystore::import_own_key_backup(
        services.pgp_key_store().as_ref(),
        services.vault().as_ref(),
        None,
        &backup,
        &code,
        SystemTime::now(),
    )
    .expect("import");
    store_raw_mail(&services, id, &raw).expect("store again");
    assert_eq!(text::<String>(&services, decryption, id), "ok");
    let body: String = text(
        &services,
        "SELECT text_plain FROM message_bodies WHERE message_id = ?1",
        id,
    );
    assert_eq!(body.trim(), "The secret text.");
    let subject: String = text(&services, "SELECT subject FROM messages WHERE id = ?1", id);
    assert_eq!(subject, "The real subject");
}
