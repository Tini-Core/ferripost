//! How large the mailbox is. Only counts: accounts are 1, 2, … and folders
//! are told apart by their role.

use std::path::Path;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

const TABLES: [(&str, &str); 15] = [
    ("messages", "messages"),
    ("bodies", "message_bodies"),
    ("attachments", "attachments"),
    ("header_details", "message_header_details"),
    ("annotations", "ai_annotations"),
    ("decisions", "ai_decisions"),
    ("search_index_states", "message_embedding_state"),
    ("contacts", "contact_stats"),
    ("tasks", "tasks"),
    ("operations_waiting", "op_queue"),
    ("rules", "rules"),
    ("calendar_objects", "cal_objects"),
    ("calendar_instances", "cal_instances"),
    ("address_book_contacts", "dav_contacts"),
    ("drafts", "drafts"),
];

/// Settings that change how much the app has to do.
const SETTINGS: [&str; 9] = [
    "mail.showFolders",
    "ai.triageProvider",
    "privacy.localOnly",
    "ai.enabled",
    "followup.enabled",
    "tasks.autoCreate",
    "security.autoJunk",
    "ui.colorTheme",
    "ui.density",
];

fn number(conn: &Connection, sql: &str) -> Option<i64> {
    conn.query_row(sql, [], |row| row.get(0)).ok()
}

/// The rows of a query as objects. Empty when it fails, so that the rest of
/// the export still tells something.
fn rows(conn: &Connection, sql: &str) -> Vec<Value> {
    let read = || {
        let mut stmt = conn.prepare(sql)?;
        let names: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
        stmt.query_map([], |row| {
            let mut object = Map::new();
            for (i, name) in names.iter().enumerate() {
                let value = match row.get(i)? {
                    rusqlite::types::Value::Integer(n) => json!(n),
                    rusqlite::types::Value::Text(text) => json!(text),
                    _ => Value::Null,
                };
                object.insert(name.clone(), value);
            }
            Ok(Value::Object(object))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
    };
    read().unwrap_or_default()
}

pub fn collect(conn: &Connection) -> Value {
    let database = Path::new(conn.path().unwrap_or_default());
    let accounts = rows(
        conn,
        "SELECT row_number() OVER (ORDER BY id) AS account, provider, sync_days, ai_enabled,
                (SELECT count(*) FROM folders f WHERE f.account_id = a.id) AS folders,
                (SELECT count(*) FROM messages m WHERE m.account_id = a.id) AS messages,
                (SELECT count(DISTINCT thread_key) FROM messages m
                  WHERE m.account_id = a.id) AS threads
           FROM accounts a ORDER BY id",
    );
    // The role comes from the server, so unknown ones are not repeated here.
    let folders = rows(
        conn,
        "SELECT CASE WHEN special_use IN ('\\Inbox', '\\Sent', '\\Drafts', '\\Trash', '\\Junk',
                                          '\\Archive', '\\All', '\\Flagged')
                     THEN special_use ELSE 'other' END AS role,
                sync_mode, count(*) AS folders
           FROM folders GROUP BY 1, 2",
    );
    let jobs = rows(
        conn,
        "SELECT kind, status, count(*) AS jobs FROM ai_jobs GROUP BY kind, status",
    );
    let indexes = rows(
        conn,
        "SELECT tbl_name AS \"table\", name FROM sqlite_master WHERE type = 'index' ORDER BY 1, 2",
    );
    let totals: Map<String, Value> = TABLES
        .iter()
        .map(|(name, table)| {
            let count = number(conn, &format!("SELECT count(*) FROM {table}"));
            ((*name).to_owned(), json!(count))
        })
        .collect();
    let settings: Map<String, Value> = SETTINGS
        .iter()
        .filter_map(|key| {
            let value = ferripost_db::repos::get_setting(conn, key).ok()??;
            Some(((*key).to_owned(), json!(value)))
        })
        .collect();
    let mut wal = database.as_os_str().to_owned();
    wal.push("-wal");
    let bytes = |file: &Path| std::fs::metadata(file).ok().map(|file| file.len());
    json!({
        "accounts": accounts,
        "totals": totals,
        "threads": number(conn, "SELECT count(DISTINCT thread_key) FROM messages"),
        "bodies_waiting":
            number(conn, "SELECT count(*) FROM messages WHERE body_state = 'none'"),
        "folders_by_role": folders,
        "largest_folder":
            number(conn, "SELECT max(n) FROM (SELECT count(*) n FROM messages GROUP BY folder_id)"),
        "largest_thread":
            number(conn, "SELECT max(n) FROM (SELECT count(*) n FROM messages GROUP BY thread_key)"),
        "ai_jobs": jobs,
        "database": {
            "file_bytes": bytes(database),
            "wal_bytes": bytes(Path::new(&wal)),
            "page_size": number(conn, "PRAGMA page_size"),
            "page_count": number(conn, "PRAGMA page_count"),
            "free_pages": number(conn, "PRAGMA freelist_count"),
            "schema_version": number(conn, "PRAGMA user_version"),
        },
        "indexes": indexes,
        "settings": settings,
    })
}
