//! Which mail is announced and what the Dock badge counts.
//!
//! Only fresh, unread inbox mail that the AI finds important enough makes a
//! notification. Older mail from a first sync stays silent.

use ferripost_core::i18n::{StringKey, fmt, t};
use ferripost_core::{AppError, AppEvent, Language};
use ferripost_db::{DbError, repos};
use ferripost_macos::notifications::NativeNotification;
use rusqlite::{Connection, OptionalExtension, params};

use super::super::services::{LiveAppServices, NotificationKind};

const FRESH_MS: i64 = 30 * 60_000;
const URGENT: i64 = 5;
/// Starts the id of a mail notification; the thread key follows.
const MAIL_ID_PREFIX: &str = "mail:";
/// Starts the id of a reminder; the event and its occurrence follow.
const EVENT_ID_PREFIX: &str = "event:";

fn is_on(conn: &Connection, key: &str) -> Result<bool, DbError> {
    Ok(repos::get_setting(conn, key)?.is_none_or(|value| value == "1"))
}

fn language(services: &LiveAppServices) -> Result<Language, DbError> {
    let stored = services
        .db()
        .read_err(|conn| repos::get_setting(conn, "ui.language"))?;
    Ok(match stored.as_deref() {
        Some("en") => Language::En,
        _ => Language::De,
    })
}

fn min_priority(conn: &Connection) -> Result<i64, DbError> {
    Ok(repos::get_setting(conn, "notifications.minPriority")?
        .and_then(|value| value.parse::<i64>().ok())
        .map_or(4, |value| value.clamp(1, 5)))
}

/// Contents are hidden unless the user chose to show them.
pub(crate) fn hides_content(services: &LiveAppServices) -> bool {
    services
        .db()
        .read_err(|conn| repos::get_setting(conn, "notifications.hideContent"))
        .map_or(true, |value| value.as_deref() != Some("0"))
}

fn mail_notification(
    conn: &Connection,
    message_id: i64,
    now: i64,
) -> Result<Option<NativeNotification>, DbError> {
    if !is_on(conn, "notifications.enabled")? {
        return Ok(None);
    }
    let found = conn
        .query_row(
            "SELECT m.thread_key, m.subject, coalesce(m.from_name, m.from_addr), a.priority,
                    coalesce(a.summary, m.subject, '')
             FROM messages m
             JOIN ai_annotations a ON a.message_id = m.id
             JOIN folders f ON f.id = m.folder_id
             WHERE m.id = ?1 AND f.special_use = '\\Inbox' AND m.seen = 0
               AND a.priority >= ?2 AND m.date >= ?3",
            params![message_id, min_priority(conn)?, now - FRESH_MS],
            |row| {
                Ok(NativeNotification {
                    id: format!("{MAIL_ID_PREFIX}{}", row.get::<_, String>(0)?),
                    subtitle: row.get(1)?,
                    title: row
                        .get::<_, Option<String>>(2)?
                        .unwrap_or_else(|| "Ferripost".to_owned()),
                    sound: row.get::<_, i64>(3)? >= URGENT,
                    body: row.get(4)?,
                    button: None,
                })
            },
        )
        .optional()?;
    Ok(found)
}

/// What a click on a notification, or on its button, asks for.
pub(crate) fn clicked(id: &str, button: bool) -> Option<AppEvent> {
    if let Some(key) = id.strip_prefix(MAIL_ID_PREFIX) {
        return Some(AppEvent::OpenThread(key.to_owned()));
    }
    let (object_id, part) = id.strip_prefix(EVENT_ID_PREFIX)?.split_once(':')?;
    Some(AppEvent::OpenEvent {
        object_id: object_id.parse().ok()?,
        recurrence_id: (!part.is_empty()).then(|| part.to_owned()),
        join: button,
    })
}

/// Shows the calendar reminders that are due.
pub(crate) fn remind(services: &LiveAppServices, now: i64) -> Result<(), AppError> {
    // Without a way to show them they stay unmarked.
    if !services.notification_sink().is_available() {
        return Ok(());
    }
    let lang = language(services)?;
    let due = services
        .db()
        .write(|tx| Ok(ferripost_dav::calendar::take_due_reminders(tx, now, lang)?))
        .map_err(|_| AppError::Unavailable)?;
    // They are marked as shown, so one that fails must not take the rest along.
    let mut result = Ok(());
    for notice in due {
        let part = notice.recurrence_id.unwrap_or_default();
        let shown = services.deliver_notification(
            NotificationKind::Calendar,
            hides_content(services),
            NativeNotification {
                id: format!("{EVENT_ID_PREFIX}{}:{part}", notice.object_id),
                title: notice.title,
                subtitle: None,
                body: notice.body,
                sound: true,
                button: notice
                    .can_join
                    .then(|| t(lang, StringKey::RailAgendaJoin).to_owned()),
            },
        );
        result = result.and(shown.map(|_| ()));
    }
    result
}

/// Announces a freshly sorted mail when it is important enough.
pub(crate) fn announce_mail(services: &LiveAppServices, message_id: i64, now: i64) {
    if !services.notification_sink().is_available() {
        return;
    }
    let result: Result<(), AppError> = services
        .db()
        .read_err(|conn| mail_notification(conn, message_id, now))
        .map_err(AppError::from)
        .and_then(|notification| {
            if let Some(notification) = notification {
                let hidden = hides_content(services);
                services.deliver_notification(NotificationKind::Mail, hidden, notification)?;
            }
            Ok(())
        });
    if let Err(error) = result {
        services.report("mail notification", &error);
    }
}

/// More returned conversations than this share one notification.
const RETURNED_ONE_BY_ONE: usize = 3;

fn returned_notifications(
    threads: Vec<repos::ReturnedThread>,
    lang: Language,
) -> Vec<NativeNotification> {
    let back = t(lang, StringKey::NoticeSnoozeBack);
    let count = threads.len();
    let together = count > RETURNED_ONE_BY_ONE;
    threads
        .into_iter()
        .take(if together { 1 } else { count })
        .map(|thread| {
            let id = format!("{MAIL_ID_PREFIX}{}", thread.thread_key);
            let (title, subtitle, body) = if together {
                let title = fmt(
                    lang,
                    StringKey::NoticeSnoozesBack,
                    &[("n", &count.to_string())],
                );
                (title, None, back.to_owned())
            } else {
                let sender = thread.sender.unwrap_or_else(|| "Ferripost".to_owned());
                (sender, thread.subject, back.to_owned())
            };
            NativeNotification {
                id,
                title,
                subtitle,
                body,
                sound: true,
                button: None,
            }
        })
        .collect()
}

/// Shows snoozed mail whose time has come. The list compares the times with
/// the clock itself, so this only makes it look again and tells the user.
pub(crate) fn return_snoozed(services: &LiveAppServices, now: i64) -> Result<(), AppError> {
    let db = services.db();
    if !db.read_err(|conn| repos::has_returned_threads(conn, now))? {
        return Ok(());
    }
    let threads = db.write_err(|tx| repos::take_returned_threads(tx, now))?;
    services.events().publish(AppEvent::SnoozedMailReturned);
    update_badge(services);
    if !services.notification_sink().is_available()
        || !db.read_err(|conn| is_on(conn, "notifications.enabled"))?
    {
        return Ok(());
    }
    let hidden = hides_content(services);
    let mut result = Ok(());
    for notice in returned_notifications(threads, language(services)?) {
        let shown = services.deliver_notification(NotificationKind::Mail, hidden, notice);
        result = result.and(shown.map(|_| ()));
    }
    result
}

/// Important unread threads in the inbox, not every unread mail.
fn important_unread(conn: &Connection) -> Result<u32, DbError> {
    Ok(conn.query_row(
        "SELECT count(DISTINCT m.thread_key)
         FROM messages m
         JOIN ai_annotations a ON a.message_id = m.id
         JOIN folders f ON f.id = m.folder_id
         WHERE f.special_use = '\\Inbox' AND m.seen = 0
           AND coalesce(a.user_override_category, a.category) NOT IN ('promotions', 'newsletter')
           AND a.priority >= ?1
           AND m.id NOT IN (SELECT message_id FROM snoozed_messages WHERE wake_at > ?2)",
        [min_priority(conn)?, ferripost_core::now_ms()],
        |row| row.get(0),
    )?)
}

pub(crate) fn update_badge(services: &LiveAppServices) {
    let sink = services.notification_sink();
    if sink.is_available()
        && let Ok(count) = services.db().read_err(important_unread)
    {
        sink.set_badge(count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn conn() -> Connection {
        let conn = ferripost_db::open_in_memory().expect("db");
        conn.execute_batch(&format!(
            "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,
                                  imap_port,smtp_host,smtp_port,created_at)
               VALUES(1,'Privat','lena@example.invalid','imap','password','h',993,'h',465,0);
             INSERT INTO folders(id,account_id,path,special_use) VALUES(1,1,'INBOX','\\Inbox');
             INSERT INTO messages(id,account_id,folder_id,uid,thread_key,subject,from_name,date)
               VALUES(1,1,1,1,'t1','Bericht','Boss',{NOW}),(2,1,1,2,'t1','Re: Bericht','Boss',{NOW}),
                     (3,1,1,3,'t2','Angebot','Shop',{NOW});
             INSERT INTO ai_annotations(message_id,category,priority,summary,prompt_version,created_at)
               VALUES(1,'work',5,'Boss will den Bericht',7,0),(2,'work',4,'Noch einmal',7,0),
                     (3,'promotions',5,'Rabatt',7,0);"
        ))
        .expect("seed");
        conn
    }

    #[test]
    fn important_mail_is_announced_with_sender_and_summary() {
        let found = mail_notification(&conn(), 1, NOW).expect("query");
        assert_eq!(
            found,
            Some(NativeNotification {
                id: "mail:t1".to_owned(),
                title: "Boss".to_owned(),
                subtitle: Some("Bericht".to_owned()),
                body: "Boss will den Bericht".to_owned(),
                sound: true,
                button: None,
            })
        );
    }

    #[test]
    fn many_returned_mails_make_one_notification() {
        let thread = |n: usize| repos::ReturnedThread {
            thread_key: format!("t{n}"),
            sender: Some("Boss".to_owned()),
            subject: Some("Bericht".to_owned()),
        };
        let some = returned_notifications((0..3).map(thread).collect(), Language::En);
        assert_eq!(some.len(), 3);
        assert_eq!(
            (some[2].id.as_str(), some[2].title.as_str()),
            ("mail:t2", "Boss")
        );
        let many = returned_notifications((0..12).map(thread).collect(), Language::En);
        assert_eq!(many.len(), 1);
        assert_eq!(many[0].title, "12 snoozed mails are back");
    }

    #[test]
    fn a_click_knows_what_it_was_about() {
        assert_eq!(
            clicked("mail:t1", false),
            Some(AppEvent::OpenThread("t1".to_owned()))
        );
        let event = |recurrence_id: Option<&str>, join| {
            Some(AppEvent::OpenEvent {
                object_id: 7,
                recurrence_id: recurrence_id.map(str::to_owned),
                join,
            })
        };
        assert_eq!(clicked("event:7:", false), event(None, false));
        assert_eq!(
            clicked("event:7:20270625T100000Z", true),
            event(Some("20270625T100000Z"), true)
        );
        assert_eq!(clicked("something", false), None);
    }

    #[test]
    fn other_mail_stays_silent() {
        for change in [
            "UPDATE messages SET seen = 1",
            "UPDATE messages SET date = date - 1900000",
            "UPDATE ai_annotations SET priority = 3",
            "UPDATE folders SET special_use = '\\Archive'",
            "INSERT INTO settings(key,value) VALUES('notifications.enabled','0')",
        ] {
            let conn = conn();
            conn.execute_batch(change).expect("change");
            assert_eq!(
                mail_notification(&conn, 1, NOW).expect("query"),
                None,
                "{change}"
            );
        }
    }

    #[test]
    fn the_badge_counts_important_threads() {
        let conn = conn();
        assert_eq!(important_unread(&conn).expect("count"), 1);
        conn.execute_batch(
            "INSERT INTO snoozed_messages(message_id, wake_at)
               SELECT id, 9000000000000 FROM messages WHERE thread_key = 't1'",
        )
        .expect("snooze");
        assert_eq!(important_unread(&conn).expect("count"), 0);
        conn.execute_batch("UPDATE snoozed_messages SET wake_at = 1")
            .expect("wake");
        assert_eq!(important_unread(&conn).expect("count"), 1);
        conn.execute("UPDATE messages SET seen = 1 WHERE id < 3", [])
            .expect("read");
        assert_eq!(important_unread(&conn).expect("count"), 0);
    }
}
