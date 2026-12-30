//! Text templates and names of people.

use super::*;
use crate::open_in_memory;

fn draft(name: &str, body: &str) -> MailTemplate {
    MailTemplate {
        name: name.to_owned(),
        body_text: body.to_owned(),
        body_html: format!("<p>{body}</p>"),
        ..Default::default()
    }
}

fn first_name(db: &rusqlite::Connection, address: &str) -> Option<String> {
    name_of_person(db, address).expect("name")?.first
}

#[test]
fn templates_are_kept_changed_and_deleted() {
    let db = open_in_memory().expect("open db");
    let offer = save_template(&db, &draft("offer", "Hello {first name}"), 1).expect("save");
    let thanks = save_template(&db, &draft("Danke", "Vielen Dank"), 2).expect("save");
    let untitled = save_template(&db, &draft("", "\nBis morgen\nTom"), 3).expect("save");
    let titles = |db: &rusqlite::Connection| -> Vec<String> {
        let list = list_templates(db).expect("list");
        list.iter().map(|t| t.title().to_owned()).collect()
    };
    assert_eq!(titles(&db), ["Bis morgen", "Danke", "offer"]);

    let mut changed = draft("Offer", "Hi");
    changed.id = offer;
    assert_eq!(save_template(&db, &changed, 4).expect("save"), offer);
    assert!(list_templates(&db).expect("list").contains(&changed));

    assert_eq!(recent_templates(&db, 3).expect("recent"), [0; 0]);
    mark_template_used(&db, thanks, 10).expect("used");
    mark_template_used(&db, offer, 11).expect("used");
    assert_eq!(recent_templates(&db, 3).expect("recent"), [offer, thanks]);
    assert_eq!(recent_templates(&db, 1).expect("recent"), [offer]);

    delete_template(&db, untitled).expect("delete");
    assert_eq!(titles(&db), ["Danke", "Offer"]);
    // An editor that is still open does not lose its text.
    changed.id = untitled;
    assert_eq!(save_template(&db, &changed, 5).expect("save"), untitled);
}

#[test]
fn a_person_is_called_as_in_the_address_book_or_the_mails() {
    let db = open_in_memory().expect("open db");
    let account = make_account(&db, "me@example.com", "Work");
    let inbox = make_folder(&db, account, "INBOX", Some("inbox"));
    let mut mail = make_envelope(1, "t", "Plan", 1);
    mail.from_addr = Some("Clara@Kunde.example".to_owned());
    mail.from_name = Some("Weber, Clara".to_owned());
    insert_envelope(&db, account, inbox, &mail);
    assert_eq!(
        first_name(&db, " clara@kunde.example").as_deref(),
        Some("Clara")
    );
    assert_eq!(first_name(&db, "nobody@kunde.example"), None);

    db.execute_batch(
        "INSERT INTO cal_accounts(id, name, server_url, home_url, username, created_at)
         VALUES(1, 'Work', 'https://dav.example', '', 'me', 0);
         INSERT INTO addressbooks(id, account_id, url, display_name)
         VALUES(1, 1, 'https://dav.example/a', 'People');
         INSERT INTO dav_contacts(id, addressbook_id, href, uid, full_name, given_name,
                                  family_name, updated_at)
         VALUES(1, 1, 'a', 'a', 'Klara Maria García López', 'Klara', 'García López', 1);
         INSERT INTO dav_contact_emails(contact_id, email) VALUES(1, 'clara@kunde.example');",
    )
    .expect("address book");
    let name = name_of_person(&db, "clara@kunde.example")
        .expect("name")
        .expect("known");
    assert_eq!(name.first.as_deref(), Some("Klara"));
    assert_eq!(name.last.as_deref(), Some("García López"));
    assert_eq!(name.full.as_deref(), Some("Klara García López"));
}
