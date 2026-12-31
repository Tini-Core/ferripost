use crate::{DbError, DbKey, Result, cipher};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

macro_rules! sql {
    ($file:literal) => {
        include_str!(concat!("../migrations/", $file))
    };
}

// The array position plus one is the schema version. Only append migrations.
const MIGRATIONS: [&str; 71] = [
    sql!("001_init.sql"),
    sql!("002_list_unsubscribe.sql"),
    sql!("003_tasks.sql"),
    sql!("004_signal.sql"),
    sql!("005_followups.sql"),
    sql!("006_embeddings.sql"),
    sql!("007_outbox_rules_unsub.sql"),
    sql!("008_signatures.sql"),
    sql!("009_remove_signal.sql"),
    sql!("010_nudge_cache.sql"),
    sql!("011_account_names.sql"),
    sql!("012_ignore_self_authored_tasks.sql"),
    sql!("013_search_index_foundation.sql"),
    sql!("014_message_header_details.sql"),
    sql!("015_drafts.sql"),
    sql!("016_credential_type_google.sql"),
    sql!("017_account_sync_days.sql"),
    sql!("018_followup_nudged_at.sql"),
    sql!("019_ferris_conversations.sql"),
    sql!("020_addressed_to_me.sql"),
    sql!("021_fts_trigram.sql"),
    sql!("022_embeddings_base.sql"),
    sql!("023_contact_display_name.sql"),
    sql!("024_outbox_reliability.sql"),
    sql!("025_op_queue_dead_letter.sql"),
    sql!("026_ai_profiles.sql"),
    sql!("027_ai_profiles_managed.sql"),
    sql!("028_caldav.sql"),
    sql!("029_task_caldav.sql"),
    sql!("030_carddav.sql"),
    sql!("031_invitations.sql"),
    sql!("032_event_suggestions.sql"),
    sql!("033_ai_decisions.sql"),
    sql!("034_folder_delimiter.sql"),
    sql!("035_mail_threats.sql"),
    sql!("036_message_id_per_account.sql"),
    sql!("037_folder_date_index.sql"),
    sql!("038_folder_thread_index.sql"),
    sql!("039_body_backfill.sql"),
    sql!("040_embedding_pending.sql"),
    sql!("041_folder_effdate_thread_index.sql"),
    sql!("042_pgp.sql"),
    sql!("043_pgp_key_expiry.sql"),
    sql!("044_pgp_key_origin.sql"),
    sql!("045_smime_certs.sql"),
    sql!("046_smime_peer_certs.sql"),
    sql!("047_cal_has_alarm.sql"),
    sql!("048_itip_delivery.sql"),
    sql!("049_invite_mail.sql"),
    sql!("050_invite_receiving.sql"),
    sql!("051_cal_declined.sql"),
    sql!("052_itip_first_invitation.sql"),
    sql!("053_itip_update_base.sql"),
    sql!("054_declined_restore_hold.sql"),
    sql!("055_organizer_tools.sql"),
    sql!("056_occurrence_replies.sql"),
    sql!("057_local_ollama_defaults.sql"),
    sql!("058_contact_stats_triggers.sql"),
    sql!("059_whole_drafts.sql"),
    sql!("060_faster_search.sql"),
    sql!("061_runtime_tables.sql"),
    sql!("062_planned_mail.sql"),
    sql!("063_snoozed_messages.sql"),
    sql!("064_attachment_text.sql"),
    sql!("065_scanned_files.sql"),
    sql!("066_quick_deletes.sql"),
    sql!("067_move_to_folder.sql"),
    sql!("068_senders_and_shared_mailboxes.sql"),
    sql!("069_mail_templates.sql"),
    sql!("070_read_encrypted_mail_again.sql"),
    sql!("071_calendar_provider.sql"),
];

/// The version of a database that has every migration.
pub const LATEST_VERSION: u32 = MIGRATIONS.len() as u32;

pub(super) fn check_version(db: &Connection) -> Result<u32> {
    let found = db.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?;
    let supported = LATEST_VERSION;
    if found > supported {
        return Err(DbError::DatabaseTooNew { found, supported });
    }
    Ok(found)
}

fn backup(db: &Connection, path: &Path, key: &DbKey, version: u32) -> Result<()> {
    let mut target = path.as_os_str().to_owned();
    target.push(format!(".bak-v{version}"));
    // Stage privately alongside the DB, so failed backups never replace a good one.
    let tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or(DbError::Backup)?)?;
    db.execute(
        "VACUUM INTO ?1",
        [tmp.path().to_str().ok_or(DbError::Backup)?],
    )?;
    let copy = cipher::open(tmp.path(), key, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if check_version(&copy)? != version {
        return Err(DbError::Backup);
    }
    drop(copy);
    tmp.as_file().sync_all()?;
    tmp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

pub(super) fn run(db: &mut Connection, disk: Option<(&Path, &DbKey)>) -> Result<()> {
    let version = check_version(db)?;
    if version as usize == MIGRATIONS.len() {
        return Ok(());
    }
    if version > 0
        && let Some((path, key)) = disk
    {
        backup(db, path, key, version)?;
    }
    // Rebuilding accounts with FK enforcement would cascade-delete its children.
    db.pragma_update(None, "foreign_keys", false)?;
    let result = apply(db, version);
    db.pragma_update(None, "foreign_keys", true)?;
    result
}

fn apply(db: &mut Connection, from: u32) -> Result<()> {
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(from as usize) {
        let version = (i + 1) as u32;
        let tx = db.transaction()?;
        tx.execute_batch(sql)?;
        if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(DbError::ForeignKey(version));
        }
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// Stops at an older version, to test what the next migration does.
#[cfg(test)]
pub(super) fn run_to(db: &mut Connection, version: usize) -> Result<()> {
    for sql in &MIGRATIONS[..version] {
        db.execute_batch(sql)?;
    }
    db.pragma_update(None, "user_version", version as u32)?;
    Ok(db.pragma_update(None, "foreign_keys", true)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_order_matches_migrations_dir() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .expect("migrations dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".sql"))
            .collect();
        files.sort();
        assert_eq!(files.len(), MIGRATIONS.len());
        for (i, (file, sql)) in files.iter().zip(MIGRATIONS.iter()).enumerate() {
            let n = i + 1;
            assert!(
                file.starts_with(&format!("{n:03}_")),
                "expected migration {n:03}_*, got {file}"
            );
            assert_eq!(
                std::fs::read_to_string(dir.join(file)).expect("migration SQL"),
                *sql
            );
        }
    }
}
