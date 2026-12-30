use super::*;
use crate::DbError;

fn text(db: &rusqlite::Connection, sql: &str) -> Vec<String> {
    db.prepare(sql)
        .expect("query")
        .query_map([], |row| row.get(0))
        .expect("rows")
        .collect::<rusqlite::Result<_>>()
        .expect("text")
}

fn shared(login_id: i64, email: &str, root: Option<&str>) -> NewSharedMailbox {
    NewSharedMailbox {
        login_id,
        email: email.to_owned(),
        account_name: format!("{email} by {login_id} {root:?}"),
        root: root.map(|path| SharedRoot {
            path: path.to_owned(),
            delimiter: "/".to_owned(),
        }),
        created_at: 5,
    }
}

#[test]
fn a_mail_goes_out_only_under_an_address_of_its_account() {
    let db = crate::open_in_memory().expect("db");
    let nils = make_account(&db, "Nils@linden.example", "Work");
    let club = make_account(&db, "nils@club.example", "Club");
    let sales =
        add_sender_address(&db, nils, " Sales@Linden.example ", " Linden Sales ").expect("db");
    add_sender_address(&db, nils, "info@linden.example", "  ").expect("db");
    let sender = |account, address| {
        sender_of_mail(&db, account, address)
            .expect("db")
            .map(|s| (s.email, s.name.unwrap_or_default()))
    };
    let is = |email: &str, name: &str| Some((email.to_owned(), name.to_owned()));

    assert_eq!(sender(nils, None), is("nils@linden.example", "Test User"));
    assert_eq!(
        sender(nils, Some("nils@linden.example")),
        is("nils@linden.example", "Test User")
    );
    assert_eq!(
        sender(nils, Some("SALES@linden.example")),
        is("sales@linden.example", "Linden Sales")
    );
    assert_eq!(
        sender(nils, Some("info@linden.example")),
        is("info@linden.example", "Test User")
    );
    assert_eq!(sender(club, Some("sales@linden.example")), None);
    assert_eq!(sender(nils, Some("nils@club.example")), None);
    assert_eq!(sender(nils, Some("")), None);
    assert_eq!(sender(99, None), None);

    rename_sender_address(&db, sales, "").expect("db");
    assert_eq!(
        sender(nils, Some("sales@linden.example")),
        is("sales@linden.example", "Test User")
    );
    remove_sender_address(&db, sales).expect("db");
    assert_eq!(sender(nils, Some("sales@linden.example")), None);
}

#[test]
fn an_address_belongs_to_one_account() {
    let db = crate::open_in_memory().expect("db");
    let nils = make_account(&db, "nils@linden.example", "Work");
    let club = make_account(&db, "nils@club.example", "Club");
    add_sender_address(&db, nils, "sales@linden.example", "").expect("db");
    for known in ["NILS@club.example", "sales@linden.example"] {
        let again = add_sender_address(&db, club, known, "");
        assert!(matches!(again, Err(DbError::EmailTaken)), "{known}");
    }
    let wrong = add_sender_address(&db, club, "no address", "");
    assert!(matches!(wrong, Err(DbError::InvalidInput(_))));
    assert_eq!(
        addresses_of_account(&db, nils).expect("db"),
        ["nils@linden.example", "sales@linden.example"]
    );
    delete_account(&db, nils).expect("db");
    assert!(list_sender_addresses(&db).expect("db").is_empty());
}

#[test]
fn a_shared_mailbox_signs_in_with_the_other_account() {
    let mut db = crate::open_in_memory().expect("db");
    let nils = make_account(&db, "nils@linden.example", "Work");
    let tx = db.transaction().expect("db");
    let info = add_shared_mailbox(
        &tx,
        &shared(nils, "Info@linden.example", Some("Shared/info")),
    )
    .expect("db");
    let cloud = add_shared_mailbox(&tx, &shared(nils, "cloud@linden.example", None)).expect("db");
    let nested = add_shared_mailbox(&tx, &shared(info, "deep@linden.example", None));
    assert!(matches!(nested, Err(DbError::NotFound(_))));
    let twice = add_shared_mailbox(&tx, &shared(nils, "info@linden.example", None));
    assert!(matches!(twice, Err(DbError::EmailTaken)));
    tx.commit().expect("db");

    let account = |id| get_account(&db, id).expect("db").expect("account");
    let (nils_, info_, cloud_) = (account(nils), account(info), account(cloud));
    assert_eq!(
        (nils_.login_id(), nils_.login_name()),
        (nils, "nils@linden.example")
    );
    assert_eq!(
        (info_.login_id(), info_.login_name()),
        (nils, "nils@linden.example")
    );
    assert_eq!(
        (cloud_.login_id(), cloud_.login_name()),
        (nils, "cloud@linden.example")
    );
    assert_eq!(info_.imap_host, nils_.imap_host);
    assert_eq!(info_.display_name, None);

    let root = info_.shared_root().expect("root");
    assert_eq!(root.relative("Shared/info"), Some("INBOX"));
    assert_eq!(root.relative("Shared/info/Sent"), Some("Sent"));
    for outside in ["Shared/info2", "Shared/info/", "INBOX", "Shared"] {
        assert_eq!(root.relative(outside), None, "{outside}");
    }

    // They go together with the account that opens them.
    delete_account(&db, nils).expect("db");
    assert!(list_accounts(&db).expect("db").is_empty());
}

#[test]
fn mails_read_so_far_move_into_the_shared_mailbox() {
    let mut db = crate::open_in_memory().expect("db");
    let nils = make_account(&db, "nils@linden.example", "Work");
    let own = make_folder(&db, nils, "INBOX", Some("\\Inbox"));
    let other = make_folder(&db, nils, "Shared/info", None);
    let below = make_folder(&db, nils, "Shared/info/Sent", None);
    for (folder, key) in [(own, "own"), (other, "asked"), (below, "answered")] {
        insert_envelope(&db, nils, folder, &make_envelope(1, key, key, 1));
    }
    db.execute(
        "INSERT INTO op_queue (account_id, kind, payload_json, created_at)
         VALUES (?1, 'move', json_object('folderId', ?2), 1), (?1, 'move', json_object('folderId', ?3), 1)",
        [nils, own, other],
    )
    .expect("db");
    let tx = db.transaction().expect("db");
    let info = add_shared_mailbox(
        &tx,
        &shared(nils, "info@linden.example", Some("Shared/info")),
    )
    .expect("db");
    tx.commit().expect("db");
    let moved = |table: &str, column: &str| {
        text(
            &db,
            &format!("SELECT {column} FROM {table} WHERE account_id = {info} ORDER BY 1"),
        )
    };
    assert_eq!(
        moved("folders", "path"),
        ["Shared/info", "Shared/info/Sent"]
    );
    assert_eq!(moved("messages", "subject"), ["answered", "asked"]);
    assert_eq!(moved("op_queue", "kind"), ["move"]);
    assert_eq!(
        text(
            &db,
            "SELECT coalesce(group_concat(\"table\"), '') FROM pragma_foreign_key_check"
        ),
        [""]
    );
}
