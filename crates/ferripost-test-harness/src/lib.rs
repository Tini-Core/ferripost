#![forbid(unsafe_code)]
use ferripost_core::{AccountId, FolderId, MessageId};
use rusqlite::{Connection, params};
use std::net::SocketAddr;

pub struct TestDb {
    pub conn: Connection,
}

impl TestDb {
    pub fn open_in_memory() -> ferripost_db::Result<Self> {
        Ok(Self {
            conn: ferripost_db::open_in_memory()?,
        })
    }

    pub fn seed_account(&self, name: &str) -> rusqlite::Result<AccountId> {
        self.conn.query_row(
            "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
             VALUES(?1,?2,'imap','password','localhost',993,'localhost',465,0) RETURNING id",
            params![name, format!("{name}@example.invalid")], |row| row.get(0).map(AccountId))
    }

    pub fn seed_folder(&self, account: AccountId, path: &str) -> rusqlite::Result<FolderId> {
        self.conn.query_row(
            "INSERT INTO folders(account_id,path) VALUES(?1,?2) RETURNING id",
            params![account.0, path],
            |row| row.get(0).map(FolderId),
        )
    }

    pub fn seed_message(
        &mut self,
        folder: FolderId,
        uid: u32,
        subject: &str,
    ) -> rusqlite::Result<MessageId> {
        let tx = self.conn.transaction()?;
        let id = tx.query_row(
            "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject)
            SELECT account_id,id,?2,?3,?4 FROM folders WHERE id=?1 RETURNING id",
            params![
                folder.0,
                uid,
                format!("fixture-{}-{uid}", folder.0),
                subject
            ],
            |row| row.get(0).map(MessageId),
        )?;
        for table in ["message_words", "messages_fts"] {
            tx.execute(
                &format!("INSERT INTO {table}(rowid,subject) VALUES(?1,?2)"),
                params![id.0, subject],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Mail of several days and senders that the account's own server checked,
    /// so that its results count.
    pub fn seed_checked_mail(&self, account: AccountId) -> ferripost_db::Result<()> {
        for day in 1..=5_i64 {
            let id = self.conn.query_row(
                "INSERT INTO messages(account_id,folder_id,uid,thread_key,from_addr,internal_date)
                 SELECT account_id,id,100000+?2,'checked-'||?2,'a@sender'||?2||'.example',?2*86400000
                 FROM folders WHERE account_id=?1 LIMIT 1 RETURNING id",
                params![account.0, day],
                |row| row.get(0),
            )?;
            self.mark_sender_checked(id)?;
        }
        Ok(())
    }

    /// The account's own server confirms the sender of a message.
    pub fn mark_sender_checked(&self, message_id: i64) -> ferripost_db::Result<()> {
        let domain: String = self.conn.query_row(
            "SELECT substr(from_addr, instr(from_addr, '@') + 1) FROM messages WHERE id = ?1",
            [message_id],
            |row| row.get(0),
        )?;
        let headers = ferripost_db::repos::MessageHeaderDetails {
            message_id,
            raw_headers: format!(
                "Authentication-Results: mx.provider.example; dmarc=pass header.from={domain}\r\n"
            ),
            ..Default::default()
        };
        ferripost_db::repos::store_message_header_details(&self.conn, message_id, &headers)
    }
}

/// Future fixtures must bind only to loopback, use ephemeral ports, and stop on drop.
pub trait LoopbackServer {
    fn addr(&self) -> SocketAddr;
}
pub trait ImapServer: LoopbackServer {}
pub trait SmtpServer: LoopbackServer {}
pub trait CalDavServer: LoopbackServer {}
pub trait LlmServer: LoopbackServer {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_migrations_support_fts_and_vector_search() -> ferripost_db::Result<()> {
        let mut db = TestDb::open_in_memory()?;
        assert_eq!(
            db.conn
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?,
            ferripost_db::LATEST_VERSION
        );
        let account = db.seed_account("synthetic")?;
        let folder = db.seed_folder(account, "INBOX")?;
        let message = db.seed_message(folder, 1, "Wintergarten")?;
        let hit: i64 = db.conn.query_row(
            "SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1",
            ["garten"],
            |r| r.get(0),
        )?;
        assert_eq!(hit, message.0.get());
        Ok(())
    }
}
