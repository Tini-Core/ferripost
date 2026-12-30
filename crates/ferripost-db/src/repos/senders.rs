//! The addresses the user writes from, and mailboxes of others that an account
//! may open.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::accounts::{SharedRoot, delete_account_tx, taken};
use crate::{DbError, Result};

/// An address that an account may write from besides its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderAddress {
    pub id: i64,
    pub account_id: i64,
    pub email: String,
    /// The name beside the address. Without one the name of the account is used.
    pub name: Option<String>,
}

/// Who a mail comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub email: String,
    pub name: Option<String>,
}

fn some_name(name: &str) -> Option<&str> {
    Some(name.trim()).filter(|name| !name.is_empty())
}

/// All sender addresses, in the order they were added.
pub fn list_sender_addresses(db: &Connection) -> Result<Vec<SenderAddress>> {
    let rows = db
        .prepare_cached("SELECT id, account_id, email, name FROM sender_addresses ORDER BY id")?
        .query_map([], |row| {
            Ok(SenderAddress {
                id: row.get(0)?,
                account_id: row.get(1)?,
                email: row.get(2)?,
                name: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Adds an address that `account_id` may write from. One that is known already
/// fails with [`DbError::EmailTaken`]: two accounts with the same address would
/// leave open which one sends.
pub fn add_sender_address(
    db: &Connection,
    account_id: i64,
    email: &str,
    name: &str,
) -> Result<i64> {
    let email = ferripost_core::EmailAddress::parse(email.trim())
        .map_err(|_| DbError::InvalidInput("sender address"))?;
    let email = email.as_str().to_lowercase();
    let known = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM own_addresses WHERE email = ?1)",
        [&email],
        |row| row.get(0),
    )?;
    if known {
        return Err(DbError::EmailTaken);
    }
    db.execute(
        "INSERT INTO sender_addresses (account_id, email, name) VALUES (?1, ?2, ?3)",
        params![account_id, email, some_name(name)],
    )?;
    Ok(db.last_insert_rowid())
}

pub fn rename_sender_address(db: &Connection, id: i64, name: &str) -> Result<()> {
    db.execute(
        "UPDATE sender_addresses SET name = ?2 WHERE id = ?1",
        params![id, some_name(name)],
    )?;
    Ok(())
}

pub fn remove_sender_address(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM sender_addresses WHERE id = ?1", [id])?;
    Ok(())
}

/// The addresses of an account in lower case, its own one first.
pub fn addresses_of_account(db: &Connection, account_id: i64) -> Result<Vec<String>> {
    let rows = db
        .prepare_cached(
            "SELECT o.email FROM own_addresses o JOIN accounts a ON a.id = o.account_id
             LEFT JOIN sender_addresses s ON s.account_id = a.id AND s.email = o.email
             WHERE a.id = ?1 ORDER BY o.email = lower(a.email) DESC, s.id",
        )?
        .query_map([account_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The sender of a mail that was written as `address`, or as the account when
/// that is `None`. There is none when the account may not, or no longer, write
/// from there: such a mail must not go out under another address.
pub fn sender_of_mail(
    db: &Connection,
    account_id: i64,
    address: Option<&str>,
) -> Result<Option<Sender>> {
    Ok(db
        .query_row(
            "SELECT email, name FROM (
               SELECT email, display_name AS name FROM accounts WHERE id = ?1
               UNION ALL
               SELECT s.email, coalesce(s.name, a.display_name)
               FROM sender_addresses s JOIN accounts a ON a.id = s.account_id
               WHERE a.id = ?1 AND ?2 IS NOT NULL
             ) WHERE ?2 IS NULL OR lower(email) = lower(trim(?2)) LIMIT 1",
            params![account_id, address],
            |row| {
                Ok(Sender {
                    email: row.get(0)?,
                    name: row.get(1)?,
                })
            },
        )
        .optional()?)
}

/// A mailbox of others that is added to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSharedMailbox {
    /// The account whose sign-in opens it.
    pub login_id: i64,
    pub email: String,
    pub account_name: String,
    /// Its folder on the server, see [`super::SharedMailbox`].
    pub root: Option<SharedRoot>,
    pub created_at: i64,
}

/// Adds a shared mailbox as an account of its own. Folders of it that were read
/// with the other account so far move over with their mails, so tasks and
/// snoozed mails keep what they belong to.
pub fn add_shared_mailbox(tx: &Transaction<'_>, new: &NewSharedMailbox) -> Result<i64> {
    let email = ferripost_core::EmailAddress::parse(new.email.trim())
        .map_err(|_| DbError::InvalidInput("address of a shared mailbox"))?;
    let added = tx
        .execute(
            "INSERT INTO accounts (email, account_name, display_name, provider, credential_type,
                imap_host, imap_port, smtp_host, smtp_port, tls_fingerprint256, ai_enabled,
                sync_days, created_at, login_account_id, shared_root, shared_delimiter)
             SELECT ?2, ?3, NULL, provider, credential_type, imap_host, imap_port, smtp_host,
                smtp_port, tls_fingerprint256, ai_enabled, sync_days, ?4, id, ?5, ?6
             FROM accounts WHERE id = ?1 AND login_account_id IS NULL",
            params![
                new.login_id,
                email.as_str().to_lowercase(),
                new.account_name.trim(),
                new.created_at,
                new.root.as_ref().map(|root| &root.path),
                new.root.as_ref().map(|root| &root.delimiter),
            ],
        )
        .map_err(taken)?;
    if added == 0 {
        return Err(DbError::NotFound("account of a shared mailbox"));
    }
    let id = tx.last_insert_rowid();
    if let Some(root) = &new.root {
        take_folders_over(tx, new.login_id, id, root)?;
    }
    Ok(id)
}

fn take_folders_over(db: &Connection, from: i64, to: i64, root: &SharedRoot) -> Result<()> {
    let folders: Vec<i64> = db
        .prepare("SELECT id, path FROM folders WHERE account_id = ?1")?
        .query_map([from], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<(i64, String)>>>()?
        .into_iter()
        .filter_map(|(id, path)| root.relative(&path).map(|_| id))
        .collect();
    if folders.is_empty() {
        return Ok(());
    }
    let folders = serde_json::to_string(&folders)?;
    let mails = "SELECT id FROM messages WHERE folder_id IN (SELECT value FROM json_each(?2))";
    for sql in [
        format!("UPDATE message_references SET account_id = ?1 WHERE message_id IN ({mails})"),
        format!(
            "UPDATE tasks SET account_id = ?1
             WHERE source_kind = 'mail' AND source_id IN ({mails})"
        ),
        format!("UPDATE event_suggestions SET account_id = ?1 WHERE message_id IN ({mails})"),
        "UPDATE op_queue SET account_id = ?1
         WHERE CASE WHEN json_valid(payload_json)
                    THEN json_extract(payload_json, '$.folderId') END
               IN (SELECT value FROM json_each(?2))"
            .to_owned(),
        "UPDATE messages SET account_id = ?1 WHERE folder_id IN (SELECT value FROM json_each(?2))"
            .to_owned(),
        "UPDATE folders SET account_id = ?1 WHERE id IN (SELECT value FROM json_each(?2))"
            .to_owned(),
    ] {
        db.execute(&sql, params![to, folders])?;
    }
    Ok(())
}

/// The shared mailboxes that are opened with this account.
pub fn shared_mailboxes_of(db: &Connection, login_id: i64) -> Result<Vec<i64>> {
    let rows = db
        .prepare_cached("SELECT id FROM accounts WHERE login_account_id = ?1 ORDER BY id")?
        .query_map([login_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Removes the shared mailboxes of an account that is about to go.
pub(super) fn delete_shared_mailboxes(tx: &Transaction<'_>, login_id: i64) -> Result<()> {
    for id in shared_mailboxes_of(tx, login_id)? {
        delete_account_tx(tx, id)?;
    }
    Ok(())
}
