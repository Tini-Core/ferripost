use ferripost_db::repos;
use zeroize::Zeroizing;

use super::*;
use crate::app::wiring_tests::{seed_mail, test_services};

/// What the server is told, and what the recipient sees.
#[test]
fn a_mail_goes_out_under_its_own_address_or_not_at_all() {
    let dir = tempfile::tempdir().expect("dir");
    let (services, _lock, db) = test_services(&dir).expect("services");
    let (account, ..) = seed_mail(&db).expect("seed");
    let sales = db
        .write(|tx| {
            tx.execute(
                "UPDATE accounts SET smtp_host = 'smtp.example.invalid', display_name = 'Lena'",
                [],
            )?;
            repos::add_sender_address(tx, account, "sales@linden.example", "Linden Sales")
        })
        .expect("sales");
    let label = crate::app::accounts::password_label(account);
    let password = Zeroizing::new(b"synthetic".to_vec());
    services.vault().put(&label, password).expect("password");

    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let mail = |from: Option<&str>| -> OutboxPayload {
        serde_json::from_value(serde_json::json!({
            "from": from, "to": ["tom@orchard.example"], "subject": "Offer", "textBody": "Hi",
        }))
        .expect("payload")
    };
    for (from, envelope, header) in [
        (
            Some("sales@linden.example"),
            "sales@linden.example",
            "Linden Sales",
        ),
        (None, "synthetic@example.invalid", "Lena"),
    ] {
        let payload = mail(from);
        let sender = services
            .sender_of(account, payload.from.clone())
            .expect("sender");
        let ready = runtime.block_on(prepare_delivery_async(
            services.clone(),
            account,
            &sender,
            &payload,
            Some("<1@example.invalid>"),
            CancellationToken::new(),
        ));
        let ready = ready.expect("prepared");
        assert_eq!(ready.envelope.from, envelope);
        // Signing in is always done as the account.
        let user = ready.config.username.as_deref();
        assert_eq!(user, Some("synthetic@example.invalid"));
        let raw = String::from_utf8_lossy(&ready.raw_wire_message).into_owned();
        let line = raw.lines().find(|line| line.starts_with("From:"));
        let line = line.expect("From");
        assert!(line.contains(envelope) && line.contains(header), "{line}");
    }

    // Removed while the mail waited.
    db.write(|tx| repos::remove_sender_address(tx, sales))
        .expect("removed");
    let payload = mail(Some("sales@linden.example"));
    let id = db
        .write_err(|tx| repos::enqueue_outbox(tx, account, "{}", 1, "<2@example.invalid>"))
        .expect("queued");
    let row = db.read_err(|conn| repos::get_outbox(conn, id));
    let row = row.expect("read").expect("row");
    let courier = AccountCourier::new(services, CancellationToken::new());
    let failure = runtime.block_on(courier.send(&row, &payload));
    let failure = failure.expect_err("refused");
    assert_eq!(failure.kind, SendFailureKind::Permanent);
    assert_eq!(failure.phase, DeliveryPhase::PreData);
}
