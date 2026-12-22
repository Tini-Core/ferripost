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
        tx.execute(
            "INSERT INTO messages_fts(rowid,subject) VALUES(?1,?2)",
            params![id.0, subject],
        )?;
        tx.commit()?;
        Ok(id)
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
        let embedding = vec![0_u8; 768 * size_of::<f32>()];
        db.conn.execute(
            "INSERT INTO message_vecs(rowid,embedding) VALUES(?1,?2)",
            params![message.0, embedding],
        )?;
        let nearest: i64 = db.conn.query_row(
            "SELECT rowid FROM message_vecs WHERE embedding MATCH ?1 AND k=1",
            [&embedding],
            |r| r.get(0),
        )?;
        assert_eq!(nearest, hit);
        Ok(())
    }
}
