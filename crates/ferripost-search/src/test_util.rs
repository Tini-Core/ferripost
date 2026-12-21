//! Synthetic fixtures for search tests. All data is invented; no real mail
//! content or personal data is used. Helpers take a plain `&Connection` so
//! they work on `TestDb` connections and inside `DbHandle::write`
//! transactions alike.

use ferripost_core::{AccountId, FolderId, MessageId};
use rusqlite::{Connection, params};

pub fn seed_account(conn: &Connection, name: &str) -> Result<AccountId, rusqlite::Error> {
    conn.query_row(
        "INSERT INTO accounts(account_name,email,provider,credential_type,imap_host,imap_port,smtp_host,smtp_port,created_at)
         VALUES(?1,?2,'imap','password','localhost',993,'localhost',465,0) RETURNING id",
        params![name, format!("{name}@example.invalid")],
        |row| row.get(0).map(AccountId),
    )
}

pub fn seed_folder(
    conn: &Connection,
    account: AccountId,
    path: &str,
) -> Result<FolderId, rusqlite::Error> {
    conn.query_row(
        "INSERT INTO folders(account_id,path) VALUES(?1,?2) RETURNING id",
        params![account.0.get(), path],
        |row| row.get(0).map(FolderId),
    )
}

/// Seed a message row plus its `messages_fts` row. The FTS text is folded
/// exactly like migration 021 folds at index time (ß→ss via `replace`; the
/// trigram tokenizer handles case and diacritics itself).
#[allow(clippy::too_many_arguments)]
pub fn seed_message(
    conn: &Connection,
    folder: FolderId,
    uid: u32,
    thread_key: &str,
    subject: &str,
    from_addr: Option<&str>,
    from_name: Option<&str>,
    date: i64,
    body: &str,
) -> Result<MessageId, rusqlite::Error> {
    let id = conn.query_row(
        "INSERT INTO messages(account_id,folder_id,uid,thread_key,subject,from_addr,from_name,date)
         SELECT account_id,id,?2,?3,?4,?5,?6,?7 FROM folders WHERE id=?1 RETURNING id",
        params![
            folder.0.get(),
            uid,
            thread_key,
            subject,
            from_addr,
            from_name,
            date
        ],
        |row| row.get(0).map(MessageId),
    )?;
    // Migration 021 index-time folding: replace ß with ss in every column.
    let fold_index = |text: &str| text.replace('ß', "ss").replace('ẞ', "SS");
    let sender = fold_index(&format!(
        "{} {}",
        from_name.unwrap_or(""),
        from_addr.unwrap_or("")
    ));
    conn.execute(
        "INSERT INTO messages_fts(rowid,subject,sender,recipients,body) VALUES(?1,?2,?3,'',?4)",
        params![
            id.0.get(),
            fold_index(subject),
            sender.trim(),
            fold_index(body)
        ],
    )?;
    Ok(id)
}

/// Seed a 768-dimensional vector for a message (little-endian f32 bytes,
/// exactly what `vector_candidates` binds for the KNN query).
pub fn seed_vector(
    conn: &Connection,
    message: MessageId,
    embedding: &[f32; 768],
) -> Result<(), rusqlite::Error> {
    let mut bytes = Vec::with_capacity(768 * 4);
    for value in embedding {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    conn.execute(
        "INSERT INTO message_vecs(rowid,embedding) VALUES(?1,?2)",
        params![message.0.get(), bytes],
    )?;
    Ok(())
}

/// A deterministic 768-dim embedding: `seed` drives a simple LCG so distinct
/// seeds produce distinct, reproducible vectors in [-1, 1).
pub fn synthetic_embedding(seed: u64) -> Box<[f32; 768]> {
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut values = [0.0_f32; 768];
    for value in &mut values {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let unit = (state >> 40) as f32 / (1u64 << 24) as f32;
        *value = unit * 2.0 - 1.0;
    }
    Box::new(values)
}

/// Four excluded message kinds, one per filter clause.
///
/// * `draft_flag` — `draft = 1` inside a searchable folder,
/// * `drafts_by_path` — a folder matched by path name only (`Drafts`, no
///   `special_use`),
/// * `trash_by_special_use` / `junk_by_special_use` — folders matched by
///   `special_use` only; their paths (`[Gmail]/…`) are not in the path
///   exclusion list, like real Gmail folders.
///
/// All four share the given subject and sender and carry a vector, so a
/// missing searchable filter would surface them in every channel.
pub struct UnsearchableMessages {
    pub draft_flag: MessageId,
    pub drafts_by_path: MessageId,
    pub trash_by_special_use: MessageId,
    pub junk_by_special_use: MessageId,
}

impl UnsearchableMessages {
    /// All four ids, for assertions that none of them is ever returned.
    pub fn all(&self) -> [MessageId; 4] {
        [
            self.draft_flag,
            self.drafts_by_path,
            self.trash_by_special_use,
            self.junk_by_special_use,
        ]
    }
}

/// Seed the four unsearchable messages plus their folders and vectors. Call
/// at most once per account (folder paths are fixed). `uid_start` must not
/// collide with existing uids in `searchable_folder`.
#[allow(clippy::too_many_arguments)]
pub fn seed_unsearchable_messages(
    conn: &Connection,
    account: AccountId,
    searchable_folder: FolderId,
    uid_start: u32,
    thread_prefix: &str,
    subject: &str,
    from_addr: &str,
    embedding: &[f32; 768],
) -> Result<UnsearchableMessages, rusqlite::Error> {
    let draft_flag = seed_message(
        conn,
        searchable_folder,
        uid_start,
        &format!("{thread_prefix}-draft"),
        subject,
        Some(from_addr),
        None,
        100,
        "",
    )?;
    conn.execute(
        "UPDATE messages SET draft = 1 WHERE id = ?1",
        params![draft_flag.0.get()],
    )?;

    let drafts = seed_folder(conn, account, "Drafts")?;
    let drafts_by_path = seed_message(
        conn,
        drafts,
        uid_start + 1,
        &format!("{thread_prefix}-drafts"),
        subject,
        Some(from_addr),
        None,
        200,
        "",
    )?;

    let trash = seed_folder(conn, account, "[Gmail]/Trash")?;
    conn.execute(
        "UPDATE folders SET special_use = ?1 WHERE id = ?2",
        params!["\\Trash", trash.0.get()],
    )?;
    let trash_by_special_use = seed_message(
        conn,
        trash,
        uid_start + 2,
        &format!("{thread_prefix}-trash"),
        subject,
        Some(from_addr),
        None,
        300,
        "",
    )?;

    let junk = seed_folder(conn, account, "[Gmail]/Junk")?;
    conn.execute(
        "UPDATE folders SET special_use = ?1 WHERE id = ?2",
        params!["\\Junk", junk.0.get()],
    )?;
    let junk_by_special_use = seed_message(
        conn,
        junk,
        uid_start + 3,
        &format!("{thread_prefix}-junk"),
        subject,
        Some(from_addr),
        None,
        400,
        "",
    )?;

    let hidden = UnsearchableMessages {
        draft_flag,
        drafts_by_path,
        trash_by_special_use,
        junk_by_special_use,
    };
    for id in hidden.all() {
        seed_vector(conn, id, embedding)?;
    }
    Ok(hidden)
}
