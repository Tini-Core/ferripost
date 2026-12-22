//! Account repository.
//!
//! No plaintext passwords are ever stored here — credentials live in the
//! vault (`crate::vault`), keyed by `account:<id>:secret`.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::messages::FULL_TEXT_TABLES;
use crate::{DbError, Result};

/// Provider identifiers accepted by the schema CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Gmail,
    Microsoft,
    Proton,
    Imap,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::Microsoft => "microsoft",
            Self::Proton => "proton",
            Self::Imap => "imap",
        }
    }

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "gmail" => Ok(Self::Gmail),
            "microsoft" => Ok(Self::Microsoft),
            "proton" => Ok(Self::Proton),
            "imap" => Ok(Self::Imap),
            other => Err(DbError::Sql(rusqlite::Error::InvalidParameterName(
                format!("unknown provider: {other}"),
            ))),
        }
    }
}

/// Credential type identifiers accepted by the schema CHECK constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CredentialType {
    #[serde(rename = "password")]
    Password,
    #[serde(rename = "oauth-ms")]
    OauthMs,
    #[serde(rename = "oauth-google")]
    OauthGoogle,
    #[serde(rename = "bridge")]
    Bridge,
}

impl CredentialType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OauthMs => "oauth-ms",
            Self::OauthGoogle => "oauth-google",
            Self::Bridge => "bridge",
        }
    }

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "password" => Ok(Self::Password),
            "oauth-ms" => Ok(Self::OauthMs),
            "oauth-google" => Ok(Self::OauthGoogle),
            "bridge" => Ok(Self::Bridge),
            other => Err(DbError::Sql(rusqlite::Error::InvalidParameterName(
                format!("unknown credential_type: {other}"),
            ))),
        }
    }
}

/// A row of the `accounts` table. Never holds a plaintext secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    pub id: i64,
    pub email: String,
    pub account_name: String,
    pub display_name: Option<String>,
    pub provider: Provider,
    pub credential_type: CredentialType,
    pub imap_host: String,
    pub imap_port: i64,
    pub smtp_host: String,
    pub smtp_port: i64,
    pub tls_fingerprint256: Option<String>,
    pub ai_enabled: bool,
    pub color: Option<String>,
    pub signature: Option<String>,
    pub sync_days: Option<i64>,
    pub created_at: i64,
}

/// Input for [`insert_account`]. `account_name` must be non-empty after
/// trimming (enforced by trigger, migrations 011/016) and unique
/// case-insensitively (index `idx_accounts_account_name_nocase`).
#[derive(Debug, Clone)]
pub struct NewAccount {
    pub email: String,
    pub account_name: String,
    pub display_name: Option<String>,
    pub provider: Provider,
    pub credential_type: CredentialType,
    pub imap_host: String,
    pub imap_port: i64,
    pub smtp_host: String,
    pub smtp_port: i64,
    pub tls_fingerprint256: Option<String>,
    pub ai_enabled: bool,
    pub color: Option<String>,
    pub signature: Option<String>,
    pub sync_days: Option<i64>,
    pub created_at: i64,
}

/// Fields of [`update_account`]; `None` means "leave unchanged".
#[derive(Debug, Clone, Default)]
pub struct AccountUpdate {
    pub account_name: Option<String>,
    pub sync_days: Option<Option<i64>>,
    pub signature: Option<Option<String>>,
    pub tls_fingerprint256: Option<Option<String>>,
    pub color: Option<Option<String>>,
    pub display_name: Option<Option<String>>,
}

fn row_to_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRecord> {
    let provider_raw: String = row.get("provider")?;
    let cred_raw: String = row.get("credential_type")?;
    Ok(AccountRecord {
        id: row.get("id")?,
        email: row.get("email")?,
        account_name: row.get("account_name")?,
        display_name: row.get("display_name")?,
        provider: Provider::from_str(&provider_raw).map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("bad provider")),
            )
        })?,
        credential_type: CredentialType::from_str(&cred_raw).map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("bad credential_type")),
            )
        })?,
        imap_host: row.get("imap_host")?,
        imap_port: row.get("imap_port")?,
        smtp_host: row.get("smtp_host")?,
        smtp_port: row.get("smtp_port")?,
        tls_fingerprint256: row.get("tls_fingerprint256")?,
        ai_enabled: row.get::<_, i64>("ai_enabled")? != 0,
        color: row.get("color")?,
        signature: row.get("signature")?,
        sync_days: row.get("sync_days")?,
        created_at: row.get("created_at")?,
    })
}

const ACCOUNT_COLS: &str = "id, email, account_name, display_name, provider, credential_type, \
     imap_host, imap_port, smtp_host, smtp_port, tls_fingerprint256, ai_enabled, color, \
     signature, sync_days, created_at";

/// All accounts ordered by id.
pub fn list_accounts(db: &Connection) -> Result<Vec<AccountRecord>> {
    let sql = format!("SELECT {ACCOUNT_COLS} FROM accounts ORDER BY id");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt
        .query_map([], row_to_account)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// One account by id, or `None` when absent.
pub fn get_account(db: &Connection, id: i64) -> Result<Option<AccountRecord>> {
    let sql = format!("SELECT {ACCOUNT_COLS} FROM accounts WHERE id = ?1");
    let row = db
        .prepare(&sql)?
        .query_row(params![id], row_to_account)
        .optional()?;
    Ok(row)
}

/// Find an account by case-insensitive email match.
pub fn get_account_by_email(db: &Connection, email: &str) -> Result<Option<AccountRecord>> {
    let sql = format!("SELECT {ACCOUNT_COLS} FROM accounts WHERE lower(email) = lower(?1)");
    let row = db
        .prepare(&sql)?
        .query_row(params![email], row_to_account)
        .optional()?;
    Ok(row)
}

/// Returns the number of stored messages per mail account.
pub fn message_counts_by_account(db: &Connection) -> Result<std::collections::HashMap<i64, u64>> {
    let mut stmt = db.prepare("SELECT account_id, count(*) FROM messages GROUP BY account_id")?;
    let rows = stmt
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let count: i64 = r.get(1)?;
            Ok((id, count.max(0) as u64))
        })?
        .collect::<rusqlite::Result<std::collections::HashMap<i64, u64>>>()?;
    Ok(rows)
}

/// Names the value that another account already has.
fn taken(error: rusqlite::Error) -> DbError {
    match &error {
        rusqlite::Error::SqliteFailure(code, Some(text))
            if code.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            if text.contains("account_name") {
                DbError::NameTaken
            } else if text.contains("accounts.email") {
                DbError::EmailTaken
            } else {
                error.into()
            }
        }
        _ => error.into(),
    }
}

/// Insert a new account. Returns the new row id.
///
/// Fails when `account_name` is empty (trigger), with [`DbError::NameTaken`]
/// when it duplicates an existing name case-insensitively, and with
/// [`DbError::EmailTaken`] when `email` duplicates.
pub fn insert_account(db: &Connection, new: &NewAccount) -> Result<i64> {
    db.execute(
        "INSERT INTO accounts (email, account_name, display_name, provider, credential_type,
            imap_host, imap_port, smtp_host, smtp_port, tls_fingerprint256, ai_enabled, color,
            signature, sync_days, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            new.email.to_lowercase(),
            new.account_name.trim(),
            new.display_name,
            new.provider.as_str(),
            new.credential_type.as_str(),
            new.imap_host,
            new.imap_port,
            new.smtp_host,
            new.smtp_port,
            new.tls_fingerprint256,
            if new.ai_enabled { 1i64 } else { 0i64 },
            new.color,
            new.signature,
            new.sync_days,
            new.created_at,
        ],
    )
    .map_err(taken)?;
    Ok(db.last_insert_rowid())
}

/// Update mutable account fields. Only `Some` fields in `update` are written.
pub fn update_account(db: &Connection, id: i64, update: &AccountUpdate) -> Result<bool> {
    // Build a dynamic SET clause; every value stays a bound parameter.
    let mut sets: Vec<&str> = Vec::new();
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

    if let Some(name) = &update.account_name {
        sets.push("account_name = ?");
        values.push(Box::new(name.trim().to_string()));
    }
    if let Some(sync_days) = &update.sync_days {
        sets.push("sync_days = ?");
        values.push(Box::new(*sync_days));
    }
    if let Some(sig) = &update.signature {
        sets.push("signature = ?");
        values.push(Box::new(sig.clone()));
    }
    if let Some(fp) = &update.tls_fingerprint256 {
        sets.push("tls_fingerprint256 = ?");
        values.push(Box::new(fp.clone()));
    }
    if let Some(color) = &update.color {
        sets.push("color = ?");
        values.push(Box::new(color.clone()));
    }
    if let Some(dn) = &update.display_name {
        sets.push("display_name = ?");
        values.push(Box::new(dn.clone()));
    }

    if sets.is_empty() {
        return Ok(false);
    }

    values.push(Box::new(id));
    let id_param = values.len();
    let sql = format!(
        "UPDATE accounts SET {} WHERE id = ?{}",
        sets.join(", "),
        id_param
    );
    let params_refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v.as_ref()).collect();
    let changed = db.execute(&sql, params_refs.as_slice()).map_err(taken)?;
    Ok(changed > 0)
}

/// Delete an account inside one transaction. Children cascade via foreign
/// keys — but the FTS5 and vec0 virtual tables do NOT, so their rows (and
/// the embedding state) are deleted explicitly BEFORE the account row:
/// deleted account mail must stay unsearchable.
pub fn delete_account(db: &Connection, id: i64) -> Result<bool> {
    let tx = db.unchecked_transaction()?;
    let changed = delete_account_tx(&tx, id)?;
    tx.commit()?;
    Ok(changed)
}

/// Deletes one account inside an already-open transaction (P2 #15): the
/// explicit full-text cleanup (virtual tables do not cascade via foreign
/// keys) plus the account row. The caller owns the transaction, so vault
/// secret removal can be checked BEFORE the commit — no orphaned Keychain
/// password, no half-deleted account. Returns whether a row was deleted.
pub fn delete_account_tx(tx: &Transaction<'_>, id: i64) -> Result<bool> {
    for table in FULL_TEXT_TABLES {
        tx.execute(
            &format!(
                "DELETE FROM {table} WHERE rowid IN
                   (SELECT id FROM messages WHERE account_id = ?1)"
            ),
            params![id],
        )?;
    }
    tx.execute(
        "DELETE FROM message_embedding_state WHERE message_id IN
           (SELECT id FROM messages WHERE account_id = ?1)",
        params![id],
    )?;
    let changed = tx.execute("DELETE FROM accounts WHERE id = ?1", params![id])?;
    Ok(changed > 0)
}

/// True when `account_name` is already taken (case-insensitive), optionally
/// excluding one account id (for renames).
pub fn account_name_taken(db: &Connection, name: &str, except_id: Option<i64>) -> Result<bool> {
    let found: Option<i64> = db
        .query_row(
            "SELECT id FROM accounts WHERE lower(account_name) = lower(?1) \
             AND (?2 IS NULL OR id <> ?2) LIMIT 1",
            params![name.trim(), except_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}
