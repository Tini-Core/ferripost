//! "Schedule a meeting" from a mail thread: what the new-event editor starts
//! with. Nothing is sent here.

use rusqlite::{Connection, OptionalExtension};

use super::guest_mail::is_mail_address;
use super::identity::{calendar_account_addresses, my_addresses};
use crate::calendar::repo::{self, RepoError};

const MAX_GUESTS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub email: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingDraft {
    pub summary: String,
    pub guests: Vec<Person>,
    pub calendar_id: Option<i64>,
}

/// The subject without leading "Re:", "AW:", "Fwd:", "WG:" (repeated too).
pub fn meeting_title(subject: &str) -> &str {
    let mut rest = subject.trim();
    loop {
        let Some((prefix, after)) = rest.split_once(':') else {
            return rest;
        };
        let prefix = prefix.trim_end();
        let word = match prefix.strip_suffix(']').and_then(|p| p.rsplit_once('[')) {
            Some((word, count))
                if !count.is_empty() && count.bytes().all(|b| b.is_ascii_digit()) =>
            {
                word.trim_end()
            }
            _ => prefix,
        };
        if !["re", "aw", "fw", "fwd", "wg", "antw"]
            .iter()
            .any(|known| word.eq_ignore_ascii_case(known))
        {
            return rest;
        }
        rest = after.trim_start();
    }
}

/// Senders nobody reads: no-reply addresses, bounces.
fn is_machine(address: &str) -> bool {
    let local = address.split('@').next().unwrap_or_default();
    let local = local.split(['+', '.']).next().unwrap_or_default();
    [
        "noreply",
        "no-reply",
        "donotreply",
        "do-not-reply",
        "do-notreply",
        "donot-reply",
        "mailer-daemon",
        "postmaster",
        "bounce",
        "bounces",
    ]
    .iter()
    .any(|name| {
        local == *name
            || local
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

#[derive(serde::Deserialize)]
struct Recipient {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

fn recipients(json: Option<&str>) -> Vec<Recipient> {
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// Title from the first subject; guests are everyone who wrote or was
/// addressed, except me, mailing lists and machine senders. `None` for an
/// unknown thread.
pub fn meeting_from_thread(
    db: &Connection,
    thread_key: &str,
) -> Result<Option<MeetingDraft>, RepoError> {
    struct Row {
        account_id: i64,
        subject: Option<String>,
        from: (Option<String>, Option<String>),
        to: Option<String>,
        cc: Option<String>,
        list: bool,
    }
    let rows: Vec<Row> = db
        .prepare(
            "SELECT account_id, subject, from_addr, from_name, to_json, cc_json, list_unsubscribe
               FROM messages WHERE thread_key = ?1 ORDER BY date ASC, id ASC",
        )?
        .query_map([thread_key], |row| {
            Ok(Row {
                account_id: row.get(0)?,
                subject: row.get(1)?,
                from: (row.get(2)?, row.get(3)?),
                to: row.get(4)?,
                cc: row.get(5)?,
                list: row.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return Ok(None);
    };
    let mine = my_addresses(db)?;
    let mut guests: Vec<Person> = Vec::new();
    let mut add = |address: Option<&str>, name: Option<&str>| {
        let email = address.unwrap_or_default().trim().to_ascii_lowercase();
        if !is_mail_address(&email) || mine.contains(&email) || is_machine(&email) {
            return;
        }
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        if let Some(known) = guests.iter_mut().find(|guest| guest.email == email) {
            if known.name.is_none() {
                known.name = name.map(str::to_owned);
            }
        } else if guests.len() < MAX_GUESTS {
            guests.push(Person {
                email,
                name: name.map(str::to_owned),
            });
        }
    };
    for row in &rows {
        add(row.from.0.as_deref(), row.from.1.as_deref());
        // A list mail: its sender is a person, To and Cc are the list.
        if row.list {
            continue;
        }
        for person in recipients(row.to.as_deref())
            .iter()
            .chain(&recipients(row.cc.as_deref()))
        {
            add(person.address.as_deref(), person.name.as_deref());
        }
    }
    let address: Option<String> = db
        .query_row(
            "SELECT email FROM accounts WHERE id = ?1",
            [last.account_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(Some(MeetingDraft {
        summary: meeting_title(first.subject.as_deref().unwrap_or_default()).to_owned(),
        calendar_id: suggest_calendar_id(db, last.account_id, address.as_deref())?,
        guests,
    }))
}

/// The calendar for an event that belongs to a mail account: the one its last
/// answer went into, else the first writable one of the matching calendar
/// account, else the first writable one.
pub fn suggest_calendar_id(
    db: &Connection,
    mail_account_id: i64,
    address: Option<&str>,
) -> Result<Option<i64>, RepoError> {
    let address = address.map(str::to_ascii_lowercase);
    // Calendar id, and whether its account belongs to this mail account.
    let mut writable: Vec<(i64, bool)> = Vec::new();
    for account in repo::list_cal_accounts(db)? {
        let matches = account.mail_account_id == Some(mail_account_id)
            || address
                .as_ref()
                .is_some_and(|address| calendar_account_addresses(&account).contains(address));
        for calendar in repo::list_calendars(db, account.id)? {
            let holds_events = calendar
                .components
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("VEVENT"));
            if holds_events && !calendar.read_only {
                writable.push((calendar.id, matches));
            }
        }
    }
    let remembered: Option<i64> = db
        .query_row(
            "SELECT calendar_id FROM cal_invite_calendar WHERE mail_account_id = ?1",
            [mail_account_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(remembered
        .filter(|id| writable.iter().any(|(writable, _)| writable == id))
        .or_else(|| {
            writable
                .iter()
                .find(|(_, matches)| *matches)
                .or(writable.first())
                .map(|(id, _)| *id)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_test_harness::TestDb;

    #[test]
    fn reply_prefixes_are_no_part_of_the_title() {
        for (subject, title) in [
            ("Re: AW: Fwd: Roadmap", "Roadmap"),
            ("Re[2] : Roadmap", "Roadmap"),
            ("WG:Budget: final", "Budget: final"),
            ("Reminder: Roadmap", "Reminder: Roadmap"),
            ("Roadmap", "Roadmap"),
            ("Re:", ""),
        ] {
            assert_eq!(meeting_title(subject), title, "{subject}");
        }
    }

    #[test]
    fn machine_senders_are_no_guests() {
        for address in [
            "noreply@x.test",
            "no-reply+7@x.test",
            "do-not-reply@x.test",
            "bounces-12@x.test",
            "postmaster@x.test",
        ] {
            assert!(is_machine(address), "{address}");
        }
        for address in ["nora@x.test", "bouncer@x.test", "replying@x.test"] {
            assert!(!is_machine(address), "{address}");
        }
    }

    #[test]
    fn guests_are_the_people_of_the_thread() {
        let mut db = TestDb::open_in_memory().expect("database");
        let account = db.seed_account("me").expect("account");
        let folder = db.seed_folder(account, "INBOX").expect("folder");
        let first = db.seed_message(folder, 1, "a").expect("message");
        let second = db.seed_message(folder, 2, "b").expect("message");
        let set = |id: i64, date: i64, from: &str, name: Option<&str>, to: &str, list: bool| {
            db.conn
                .execute(
                    "UPDATE messages SET thread_key = 't', subject = 'Re: Plan', date = ?2,
                       from_addr = ?3, from_name = ?4, to_json = ?5, cc_json = '[]',
                       list_unsubscribe = ?6 WHERE id = ?1",
                    rusqlite::params![id, date, from, name, to, list],
                )
                .expect("message");
        };
        let to = r#"[{"name":"","address":"me@example.invalid"},{"name":"Ben","address":"Ben@example.test"}]"#;
        set(first.0.get(), 1, "ada@example.test", None, to, false);
        let list = r#"[{"name":"","address":"team@lists.test"}]"#;
        set(
            second.0.get(),
            2,
            "ada@example.test",
            Some("Ada"),
            list,
            true,
        );

        let draft = meeting_from_thread(&db.conn, "t")
            .expect("draft")
            .expect("thread");
        assert_eq!(draft.summary, "Plan");
        assert_eq!(
            draft.guests,
            [("ada@example.test", "Ada"), ("ben@example.test", "Ben")].map(|(email, name)| {
                Person {
                    email: email.into(),
                    name: Some(name.into()),
                }
            })
        );
        assert_eq!(draft.calendar_id, None);
        assert_eq!(meeting_from_thread(&db.conn, "none").expect("none"), None);
    }
}
