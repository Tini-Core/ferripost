use super::*;
use crate::app::file_reader::tests::script;
use crate::app::intake::store_raw_mail;
use crate::app::wiring_tests::{seed_mail, test_services};
use ferripost_core::HybridSearchQuery;
use std::num::NonZeroUsize;

/// A mail with a table, a picture and a second text.
const MAIL: &[u8] = b"From: Shop <shop@example.invalid>\r\n\
To: Me <synthetic@example.invalid>\r\n\
Subject: Your order\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nSee the files.\r\n\
--b\r\nContent-Type: application/octet-stream; name=\"items.csv\"\r\n\
Content-Disposition: attachment; filename=\"items.csv\"\r\n\r\n\
Wintergarten;4711\r\n\
--b\r\nContent-Type: image/png; name=\"logo.png\"\r\n\
Content-Disposition: attachment; filename=\"logo.png\"\r\n\r\nxylophone\r\n\
--b\r\nContent-Type: text/plain; name=\"terms.txt\"\r\n\
Content-Disposition: attachment; filename=\"terms.txt\"\r\n\r\n\
Widerrufsrecht\r\n\
--b--\r\n";

fn services(dir: &tempfile::TempDir, commands: &str) -> Arc<LiveAppServices> {
    let (mut services, _, _) = test_services(dir).expect("services");
    let texts = &mut Arc::get_mut(&mut services)
        .expect("not shared yet")
        .attachment_texts;
    texts.reader = script(dir.path(), commands);
    services
}

fn found(services: &LiveAppServices, text: &str) -> Vec<Option<String>> {
    let query = HybridSearchQuery {
        text: text.to_owned(),
        account: None,
        limit: NonZeroUsize::MIN,
    };
    let hits = services
        .search_engine()
        .search_blocking(&query, None)
        .expect("search");
    let mails = services
        .db()
        .read(|conn| Ok(ferripost_search::describe_hits(conn, text, &hits)?))
        .expect("mails");
    mails.into_iter().map(|mail| mail.file).collect()
}

#[tokio::test]
async fn a_mail_is_found_by_its_files_soon_after_it_arrived() {
    let dir = tempfile::tempdir().expect("dir");
    let services = services(&dir, "cat");
    let (_, _, id) = seed_mail(services.db()).expect("mail");
    store_raw_mail(&services, id, MAIL).expect("store");
    assert_eq!(waiting(&services), 1);
    assert!(found(&services, "4711").is_empty());

    let cancel = CancellationToken::new();
    let failed = read_waiting(&services, &cancel).await.expect("read");
    assert!(!failed, "no server was asked");
    assert_eq!(waiting(&services), 0);
    assert_eq!(found(&services, "4711"), [Some("items.csv".to_owned())]);
    assert_eq!(
        found(&services, "shop widerruf"),
        [Some("terms.txt".to_owned())]
    );
    assert!(
        found(&services, "xylophone").is_empty(),
        "pictures have no text"
    );
}

#[tokio::test]
async fn a_file_that_brings_down_its_reader_does_not_come_back() {
    let dir = tempfile::tempdir().expect("dir");
    let services = services(&dir, "kill -9 $$");
    let (_, _, id) = seed_mail(services.db()).expect("mail");
    store_raw_mail(&services, id, MAIL).expect("store");
    let cancel = CancellationToken::new();
    read_waiting(&services, &cancel).await.expect("read");
    assert_eq!(waiting(&services), 0);
    assert!(found(&services, "4711").is_empty());
    assert_eq!(
        found(&services, "planning"),
        [None],
        "the mail is still there"
    );
}

#[tokio::test]
async fn mail_waits_while_its_server_or_the_reader_is_gone() {
    let dir = tempfile::tempdir().expect("dir");
    let services = services(&dir, "cat");
    let (_, _, id) = seed_mail(services.db()).expect("mail");
    store_raw_mail(&services, id, MAIL).expect("store");
    // As after a restart: nothing is in memory, and the account has no password.
    services.attachment_texts.take_arrived().expect("arrived");
    let cancel = CancellationToken::new();
    let failed = read_waiting(&services, &cancel).await.expect("read");
    assert!(failed);
    assert_eq!(waiting(&services), 1);

    let files = services
        .db()
        .read_err(|conn| repos::readable_files(conn, id))
        .expect("files");
    std::fs::remove_file(dir.path().join("reader")).expect("remove");
    let read = read_files(&services, id, files, MAIL.to_vec()).await;
    assert_eq!(read, Err(AppError::Unavailable));
    assert_eq!(waiting(&services), 1);
}
