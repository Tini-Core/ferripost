//! Tells the user about changes that never reached the server: they were shown
//! at once, so without a word the old state would just come back.

use std::collections::{BTreeMap, HashSet};

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_db::repos::DeadReason;
use gpui::Context;
use rusqlite::Connection;

use crate::chrome::{Toast, ToastKind};
use crate::shell::Shell;

/// The dropped changes that the user knows about.
#[derive(Default)]
pub(crate) struct DroppedChanges {
    mail: HashSet<i64>,
    calendar: HashSet<i64>,
}

/// A notice and the values in its text.
type Notice = (StringKey, &'static str, String);

impl DroppedChanges {
    /// Everything that was dropped before now counts as known.
    pub(crate) fn known(conn: &Connection) -> rusqlite::Result<Self> {
        let mut changes = Self::default();
        changes.take_new(conn)?;
        Ok(changes)
    }

    fn take_new(&mut self, conn: &Connection) -> rusqlite::Result<Vec<Notice>> {
        let mut mail: BTreeMap<StringKey, usize> = BTreeMap::new();
        let mut rows = conn
            .prepare("SELECT id, coalesce(last_error, '') FROM op_queue WHERE status = 'dead'")?;
        let mut rows = rows.query([])?;
        while let Some(row) = rows.next()? {
            if self.mail.insert(row.get(0)?) {
                let key = match DeadReason::of(&row.get::<_, String>(1)?) {
                    DeadReason::Attempts => StringKey::OpsDeadAttempts,
                    DeadReason::Uidvalidity => StringKey::OpsDeadUidvalidity,
                    DeadReason::NoTarget => StringKey::OpsDeadNoTarget,
                    DeadReason::FolderGone => StringKey::OpsDeadFolderGone,
                };
                *mail.entry(key).or_default() += 1;
            }
        }
        let mut notices: Vec<Notice> = mail
            .into_iter()
            .map(|(key, count)| (key, "n", count.to_string()))
            .collect();

        let mut rows = conn.prepare(
            "SELECT id, coalesce(last_error, ''), coalesce(summary, ''),
                    kind <> 'delete' AND coalesce(ics, '') LIKE '%BEGIN:VTODO%'
             FROM cal_pending_ops WHERE status = 'dead' ORDER BY id",
        )?;
        let mut rows = rows.query([])?;
        while let Some(row) = rows.next()? {
            if self.calendar.insert(row.get(0)?) {
                let error: String = row.get(1)?;
                let edited_task: bool = row.get(3)?;
                let key = match error.split(':').next() {
                    // The edit of a task is not lost: see `report_kept_aside`.
                    Some("conflict" | "deleted-on-server") if edited_task => continue,
                    Some("conflict") => StringKey::CalConflictConflict,
                    Some("deleted-on-server") => StringKey::CalConflictGone,
                    Some("forbidden") => StringKey::CalConflictForbidden,
                    _ => StringKey::CalConflictAttempts,
                };
                notices.push((key, "title", row.get(2)?));
            }
        }
        Ok(notices)
    }
}

impl Shell {
    pub(super) fn report_dropped_changes(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let Ok(notices) = db.read(|conn| Ok(self.dropped_changes.take_new(conn)?)) else {
            return;
        };
        self.show_notices(notices, cx);
    }

    /// Names the tasks that changed here and on the server.
    pub(super) fn report_kept_aside(&mut self, titles: &[String], cx: &mut Context<Self>) {
        let notices = titles
            .iter()
            .map(|title| (StringKey::TaskKeptAside, "title", title.clone()));
        self.show_notices(notices.collect(), cx);
    }

    fn show_notices(&mut self, notices: Vec<Notice>, cx: &mut Context<Self>) {
        let lang = self.state.read(cx).language;
        let now = chrono::Local::now().timestamp_millis();
        for (key, name, value) in notices {
            let toast_id = self.toasts.next_id();
            let text = fmt(lang, key, &[(name, &value)]);
            let toast = Toast {
                kind: ToastKind::Error,
                ..Toast::info(toast_id, text, now)
            };
            self.toasts.push(toast, now);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_dropped_change_is_reported_once() {
        let conn = ferripost_db::open_in_memory().expect("db");
        conn.execute_batch(
            "INSERT INTO accounts(id,account_name,email,provider,credential_type,imap_host,
                                  imap_port,smtp_host,smtp_port,created_at)
               VALUES(1,'Privat','lena@example.invalid','imap','password','h',993,'h',465,0);
             INSERT INTO cal_accounts(id,name,server_url,home_url,username,created_at)
               VALUES(1,'Kalender','https://dav.example.invalid','https://dav.example.invalid/',
                      'lena',0);
             INSERT INTO calendars(id,account_id,url,display_name)
               VALUES(1,1,'https://dav.example.invalid/a/','A');
             INSERT INTO op_queue(account_id,kind,payload_json,created_at,status,last_error)
               VALUES(1,'move','{}',0,'dead','no-target: refused');",
        )
        .expect("seed");
        let mut known = DroppedChanges::known(&conn).expect("known");
        assert!(known.take_new(&conn).expect("new").is_empty());

        conn.execute_batch(
            "INSERT INTO op_queue(account_id,kind,payload_json,created_at,status,last_error)
               VALUES(1,'move','{}',0,'dead','no-target: refused'),
                     (1,'move','{}',0,'dead','no-target: refused'),
                     (1,'setFlags','{}',0,'dead','transient IMAP error'),
                     (1,'setFlags','{}',0,'pending','transient IMAP error');
             INSERT INTO cal_pending_ops(account_id,calendar_id,kind,href,uid,summary,created_at,
                                         status,last_error)
               VALUES(1,1,'update','a','a','Lunch',0,'dead','conflict: If-Match');",
        )
        .expect("drop");
        let mut new = known.take_new(&conn).expect("new");
        new.sort_by_key(|notice| notice.2.clone());
        assert_eq!(
            new,
            [
                (StringKey::OpsDeadAttempts, "n", "1".to_owned()),
                (StringKey::OpsDeadNoTarget, "n", "2".to_owned()),
                (StringKey::CalConflictConflict, "title", "Lunch".to_owned()),
            ]
        );
        assert!(known.take_new(&conn).expect("new").is_empty());
    }
}
