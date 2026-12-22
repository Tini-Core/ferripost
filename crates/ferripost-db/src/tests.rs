use super::*;
use std::fs;
use vault::{MemoryVault, SecretVault};

#[test]
fn memory_vault_lifecycle() -> std::result::Result<(), vault::VaultError> {
    let v = MemoryVault::default();
    v.put("fixture", Zeroizing::new(vec![0; 8]))?;
    assert_eq!(v.get("fixture")?.map(|s| s.len()), Some(8));
    v.remove("fixture")?;
    assert!(v.get("fixture")?.is_none());
    Ok(())
}

fn fixture_key() -> DbKey {
    Zeroizing::new([42; 32])
}

fn assert_encrypted(path: &Path) -> Result<()> {
    assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
    let plain = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert!(
        plain
            .query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))
            .is_err()
    );
    Ok(())
}

#[test]
fn encrypted_roundtrip_requires_correct_key() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let db = DbHandle::open(&path, fixture_key())?;
    db.write(|tx| tx.execute("INSERT INTO settings VALUES (?1,?2)", ["fixture", "ok"]))?;
    drop(db);
    assert_encrypted(&path)?;
    assert!(DbHandle::open(&path, Zeroizing::new([7; 32])).is_err());
    let db = DbHandle::open(&path, fixture_key())?;
    db.read(|conn| {
        let version: String = conn.pragma_query_value(None, "cipher_version", |r| r.get(0))?;
        assert!(version.starts_with("4."));
        let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
        assert_eq!(mode, "wal");
        for (name, value) in [
            ("foreign_keys", 1),
            ("synchronous", 1),
            ("cache_size", -32000),
            ("temp_store", 2),
        ] {
            assert_eq!(
                conn.pragma_query_value(None, name, |r| r.get::<_, i32>(0))?,
                value
            );
        }
        let value: String = conn.query_row(
            "SELECT value FROM settings WHERE key=?1",
            ["fixture"],
            |r| r.get(0),
        )?;
        assert_eq!(value, "ok");
        Ok(())
    })
}

#[test]
fn encrypted_backup_precedes_upgrade_and_survives_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let db = DbHandle::open(&path, fixture_key())?;
    db.write(|tx| tx.execute_batch("DROP TABLE cal_occurrence_reply; PRAGMA user_version=55;"))?;
    drop(db);
    let db = DbHandle::open(&path, fixture_key())?;
    assert_eq!(
        db.read(|c| c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0)))?,
        58
    );
    let backup = dir.path().join("mail.db.bak-v55");
    assert_encrypted(&backup)?;
    let copy = cipher::open(
        &backup.canonicalize()?,
        &fixture_key(),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    assert_eq!(migrate::check_version(&copy)?, 55);
    assert!(!copy.table_exists(None, "cal_occurrence_reply")?);
    Ok(())
}

#[test]
fn downgrade_is_refused_and_migration_failure_restores_foreign_keys() -> Result<()> {
    let mut db = open_in_memory()?;
    db.pragma_update(None, "user_version", 59)?;
    assert!(matches!(
        migrate::run(&mut db, None),
        Err(DbError::DatabaseTooNew {
            found: 59,
            supported: 58
        })
    ));
    db.execute_batch(
        "PRAGMA user_version=55; DROP TABLE cal_occurrence_reply;
        PRAGMA foreign_keys=OFF;
        INSERT INTO folders(account_id,path) VALUES(999,'fixture');
        PRAGMA foreign_keys=ON;",
    )?;
    assert!(matches!(
        migrate::run(&mut db, None),
        Err(DbError::ForeignKey(56))
    ));
    assert_eq!(migrate::check_version(&db)?, 55);
    assert!(!db.table_exists(None, "cal_occurrence_reply")?);
    assert!(db.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))?);
    Ok(())
}

#[test]
fn migration_057_defaults_ai_to_local_ollama_and_apple_dictation() -> Result<()> {
    let db = open_in_memory()?;
    let get = |key: &str| -> Result<Option<String>> {
        let mut stmt = db.prepare("SELECT value FROM settings WHERE key = ?1")?;
        let mut rows = stmt.query([key])?;
        Ok(rows.next()?.map(|r| r.get(0)).transpose()?)
    };
    assert_eq!(get("ai.triageProfile")?.as_deref(), Some("ollama"));
    assert_eq!(get("ai.draftProfile")?.as_deref(), Some("ollama"));
    assert_eq!(get("ai.sttProfile")?.as_deref(), Some("apple"));
    let first_profile: String = db.query_row(
        "SELECT id FROM ai_profiles ORDER BY sort_order ASC, created_at ASC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(first_profile, "ollama");
    Ok(())
}

#[test]
fn wal_readers_see_only_committed_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = DbHandle::open(&dir.path().join("mail.db"), fixture_key())?;
    let count = || {
        db.read(|conn| {
            conn.query_row(
                "SELECT count(*) FROM settings WHERE key=?1",
                ["fixture"],
                |r| r.get::<_, i64>(0),
            )
        })
    };
    db.write(|tx| {
        tx.execute("INSERT INTO settings VALUES (?1,?2)", ["fixture", "ok"])?;
        assert_eq!(count().expect("concurrent read"), 0);
        Ok(())
    })?;
    assert_eq!(count()?, 1);
    Ok(())
}
