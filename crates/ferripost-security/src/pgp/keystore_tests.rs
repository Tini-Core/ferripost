use std::time::{Duration, SystemTime};

use super::keystore::own::{passphrase_label, seal_label};
use super::keystore::*;
use crate::vault::{FailingVault, MemorySecretVault, SecretVault as _};
use pgp::types::KeyVersion;

fn now() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_000_000)
}

#[test]
fn generates_and_unlocks_own_key() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info = generate_own_key(
        &store,
        &vault,
        None,
        Some("Tim Example"),
        "tim@me.example",
        now(),
    )
    .expect("generate");
    assert_eq!(info.user_ids.len(), 1);
    assert!(info.user_ids[0].contains("tim@me.example"));
    assert_eq!(info.origin, KeyOrigin::Generated);
    let entry = store
        .own_entry(&info.fingerprint)
        .expect("store read")
        .expect("entry");
    assert!(!entry.sealed_private.is_empty());
    let (key, passphrase) = unlock_own_key(&store, &vault, &info.fingerprint).expect("unlock");
    assert!(is_locked(&key));
    assert!(!passphrase.is_empty());
    assert!(verify_passphrase(&key, &passphrase));
    let public = parse_public_key(info.armored_public.as_bytes()).expect("public");
    assert!(key_addresses(&public).contains(&"tim@me.example".to_owned()));
}

#[test]
fn generates_v6_key_with_v6_fingerprint() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info = generate_own_key_with_version(
        &store,
        &vault,
        None,
        None,
        "v6@me.example",
        now(),
        KeyVersion::V6,
    )
    .expect("generate v6");
    assert_eq!(info.fingerprint.len(), 64);
    let (key, passphrase) = unlock_own_key(&store, &vault, &info.fingerprint).expect("unlock v6");
    assert!(verify_passphrase(&key, &passphrase));
    assert!(key_addresses(&key.to_public_key()).contains(&"v6@me.example".to_owned()));
}

#[test]
fn import_rejects_wrong_passphrase() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info = generate_own_key(&store, &vault, None, None, "a@b.c", now()).expect("generate");
    let (key, _) = unlock_own_key(&store, &vault, &info.fingerprint).expect("unlock");
    let armored = armor_secret_key(&key).expect("armor");
    let store2 = MemoryPgpKeyStore::new();
    let vault2 = MemorySecretVault::new();
    assert!(import_own_key(&store2, &vault2, None, &armored, Some("wrong"), now()).is_err());
    assert!(import_own_key(&store2, &vault2, None, &armored, None, now()).is_err());
}

#[test]
fn import_roundtrip_with_correct_passphrase() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info = generate_own_key(&store, &vault, None, None, "a@b.c", now()).expect("generate");
    let (key, passphrase) = unlock_own_key(&store, &vault, &info.fingerprint).expect("unlock");
    let armored = armor_secret_key(&key).expect("armor");
    let store2 = MemoryPgpKeyStore::new();
    let vault2 = MemorySecretVault::new();
    let imported =
        import_own_key(&store2, &vault2, None, &armored, Some(&passphrase), now()).expect("import");
    assert_eq!(imported.fingerprint, info.fingerprint);
    let (imported_key, imported_passphrase) =
        unlock_own_key(&store2, &vault2, &imported.fingerprint).expect("unlock imported");
    assert_ne!(imported_passphrase.as_str(), passphrase.as_str());
    assert!(!verify_passphrase(&imported_key, &passphrase));
    assert!(verify_passphrase(&imported_key, &imported_passphrase));
}

#[test]
fn peer_keys_require_matching_address() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let public = parse_public_key(info.armored_public.as_bytes()).expect("public");
    assert!(
        upsert_peer_key(
            &store,
            "mallory@evil.example",
            &public,
            PeerKeySource::Autocrypt,
            false,
            now()
        )
        .expect("read")
        .is_none()
    );
    assert!(
        upsert_peer_key(
            &store,
            "tim@me.example",
            &public,
            PeerKeySource::Autocrypt,
            true,
            now()
        )
        .expect("read")
        .is_some()
    );
    assert_eq!(store.list_peers().expect("list").len(), 1);
    assert!(
        encryption_key_for(&store, "tim@me.example", now())
            .expect("read")
            .is_some()
    );
}

#[test]
fn recent_key_change_detects_replacement() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let first =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("first");
    let first_public = parse_public_key(first.armored_public.as_bytes()).expect("public");
    let t0 = now();
    upsert_peer_key(
        &store,
        "tim@me.example",
        &first_public,
        PeerKeySource::Wkd,
        false,
        t0,
    )
    .expect("store");
    let second_store = MemoryPgpKeyStore::new();
    let second_vault = MemorySecretVault::new();
    let second = generate_own_key(
        &second_store,
        &second_vault,
        None,
        None,
        "tim@me.example",
        now(),
    )
    .expect("second");
    let second_public = parse_public_key(second.armored_public.as_bytes()).expect("public");
    let t1 = t0 + Duration::from_secs(3600);
    upsert_peer_key(
        &store,
        "tim@me.example",
        &second_public,
        PeerKeySource::Wkd,
        false,
        t1,
    )
    .expect("store");
    assert_eq!(
        recent_key_change_in(
            &store.list_peers().expect("list"),
            "tim@me.example",
            &second.fingerprint,
            t1 + Duration::from_secs(60)
        ),
        Some(t1)
    );
    assert!(
        recent_key_change_in(
            &store.list_peers().expect("list"),
            "tim@me.example",
            &second.fingerprint,
            t1 + KEY_CHANGE_NOTICE + Duration::from_secs(1)
        )
        .is_none()
    );
    let manual_store = MemoryPgpKeyStore::new();
    upsert_peer_key(
        &manual_store,
        "tim@me.example",
        &first_public,
        PeerKeySource::Manual,
        false,
        t0,
    )
    .expect("store");
    upsert_peer_key(
        &manual_store,
        "tim@me.example",
        &second_public,
        PeerKeySource::Manual,
        false,
        t1,
    )
    .expect("store");
    assert!(
        recent_key_change_in(
            &manual_store.list_peers().expect("list"),
            "tim@me.example",
            &second.fingerprint,
            t1
        )
        .is_none()
    );
}

#[test]
fn extends_expiry_without_changing_identity() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let extended = extend_own_key_with_duration(
        &store,
        &vault,
        &info.fingerprint,
        Duration::from_secs(30 * 24 * 60 * 60),
        now(),
    )
    .expect("extend");
    assert_eq!(extended.fingerprint, info.fingerprint);
    assert!(extended.expires_at.is_some_and(|expiry| expiry > now()));
    let (key, passphrase) =
        unlock_own_key(&store, &vault, &info.fingerprint).expect("unlock extended");
    assert!(verify_passphrase(&key, &passphrase));
    key.verify_bindings().expect("valid bindings");
    assert!(key_expiry(&key.to_public_key()).is_some());
}

#[test]
fn backup_export_import_roundtrip() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let (_, original_passphrase) =
        unlock_own_key(&store, &vault, &info.fingerprint).expect("original passphrase");
    let (armored, recovery) =
        export_own_key_backup(&store, &vault, &info.fingerprint, now()).expect("backup");
    let groups: Vec<&str> = recovery.split('-').collect();
    assert_eq!(groups.len(), 9);
    assert!(
        groups
            .iter()
            .all(|group| group.len() == 4 && group.bytes().all(|b| b.is_ascii_digit()))
    );
    assert!(armored.contains("BEGIN PGP MESSAGE"));
    let store2 = MemoryPgpKeyStore::new();
    let vault2 = MemorySecretVault::new();
    let restored =
        import_own_key_backup(&store2, &vault2, None, &armored, &recovery, now()).expect("restore");
    assert_eq!(restored.fingerprint, info.fingerprint);
    let (restored_key, restored_passphrase) =
        unlock_own_key(&store2, &vault2, &restored.fingerprint).expect("unlock restored");
    assert_ne!(restored_passphrase.as_str(), original_passphrase.as_str());
    assert!(!verify_passphrase(&restored_key, &original_passphrase));
    assert!(verify_passphrase(&restored_key, &restored_passphrase));
    let store3 = MemoryPgpKeyStore::new();
    let vault3 = MemorySecretVault::new();
    assert!(
        import_own_key_backup(
            &store3,
            &vault3,
            None,
            &armored,
            "0000-0000-0000-0000-0000-0000-0000-0000-0000",
            now()
        )
        .is_err()
    );
}

// ----- Versioned seal labels and crash-safe replacement -----

#[test]
fn seal_labels_are_versioned_and_old_generation_is_retired() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let fpr = &info.fingerprint;
    // First generation lives under an immutable version label, never the
    // legacy unversioned one.
    assert!(vault.get(&seal_label(fpr, 1)).expect("get").is_some());
    assert!(vault.get(&seal_label(fpr, 0)).expect("get").is_none());
    assert!(vault.get(&passphrase_label(fpr, 1)).expect("get").is_some());

    extend_own_key_with_duration(
        &store,
        &vault,
        fpr,
        Duration::from_secs(30 * 24 * 60 * 60),
        now(),
    )
    .expect("extend");
    // The new generation is committed under v2 and the v1 labels are retired
    // only after reopening succeeded.
    assert!(vault.get(&seal_label(fpr, 2)).expect("get").is_some());
    assert!(vault.get(&seal_label(fpr, 1)).expect("get").is_none());
    assert!(vault.get(&passphrase_label(fpr, 2)).expect("get").is_some());
    assert!(vault.get(&passphrase_label(fpr, 1)).expect("get").is_none());
    let entry = store.own_entry(fpr).expect("store read").expect("entry");
    assert_eq!(entry.seal_version, 2);
    unlock_own_key(&store, &vault, fpr).expect("unlock after rotation");
}

#[test]
fn extended_public_armor_reflects_new_expiry() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let extended = extend_own_key_with_duration(
        &store,
        &vault,
        &info.fingerprint,
        Duration::from_secs(30 * 24 * 60 * 60),
        now(),
    )
    .expect("extend");
    // The recomputed armor carries the new expiry, not the stale one.
    let public = parse_public_key(extended.armored_public.as_bytes()).expect("armor parses");
    assert_eq!(key_expiry(&public), extended.expires_at);
    assert_ne!(extended.armored_public, info.armored_public);
    let stored = store
        .own_entry(&info.fingerprint)
        .expect("store read")
        .expect("entry");
    assert_eq!(stored.info.armored_public, extended.armored_public);
    assert_eq!(stored.info.expires_at, extended.expires_at);
}

#[test]
fn seal_rotation_survives_failure_at_every_step() {
    // Fault injection: fail each vault operation of an expiry extension in
    // turn. After every intermediate failure the previous private material
    // must still open; a fully committed extension must open as the new key.
    for fail_at in 1..=12usize {
        let store = MemoryPgpKeyStore::new();
        let vault = FailingVault::new(MemorySecretVault::new());
        let info = generate_own_key(&store, &vault, None, None, "tim@me.example", now())
            .expect("generate");
        let before = store
            .own_entry(&info.fingerprint)
            .expect("store read")
            .expect("entry");

        vault.fail_on_next(fail_at);
        let result = extend_own_key_with_duration(
            &store,
            &vault,
            &info.fingerprint,
            Duration::from_secs(30 * 24 * 60 * 60),
            now(),
        );
        vault.allow_all();

        let (key, passphrase) = unlock_own_key(&store, &vault, &info.fingerprint)
            .unwrap_or_else(|| panic!("private material unreadable after failure at op {fail_at}"));
        assert!(verify_passphrase(&key, &passphrase));
        key.verify_bindings().expect("valid bindings");

        match result {
            Ok(extended) => {
                // Committed: new generation readable, old labels retired.
                let after = store
                    .own_entry(&info.fingerprint)
                    .expect("store read")
                    .expect("entry");
                assert_eq!(after.seal_version, before.seal_version + 1);
                assert!(extended.expires_at.is_some_and(|expiry| expiry > now()));
            }
            Err(_) => {
                // Rolled back: stored ciphertext and version are untouched.
                let after = store
                    .own_entry(&info.fingerprint)
                    .expect("store read")
                    .expect("entry");
                assert_eq!(after.sealed_private, before.sealed_private);
                assert_eq!(after.seal_version, before.seal_version);
                assert_eq!(after.info.armored_public, before.info.armored_public);
            }
        }
    }
}

#[test]
fn delete_own_key_keeps_entry_on_vault_failure_and_retry_cleans_secrets() {
    let store = MemoryPgpKeyStore::new();
    let vault = FailingVault::new(MemorySecretVault::new());
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let fpr = &info.fingerprint;
    assert!(vault.get(&passphrase_label(fpr, 1)).expect("get").is_some());

    // Fail the first vault removal during delete_own_key.
    vault.fail_on_next(1);
    assert!(delete_own_key(&store, &vault, fpr).is_err());
    vault.allow_all();
    // Store entry MUST remain intact so retry knows seal_version = 1.
    assert!(
        store.own_entry(fpr).expect("store read").is_some(),
        "store entry must not be deleted before vault secrets are removed"
    );

    // Retry succeeds and removes both vault secrets and store entry.
    delete_own_key(&store, &vault, fpr).expect("retry delete");
    assert!(store.own_entry(fpr).expect("store read").is_none());
    assert!(vault.get(&passphrase_label(fpr, 1)).expect("get").is_none());
    assert!(vault.get(&seal_label(fpr, 1)).expect("get").is_none());
}

#[test]
fn sqlite_pgp_key_store_persists_across_reopen_and_preserves_user_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("pgp-store.sqlite");
    let key = ferripost_db::DbKey::default();
    let vault = MemorySecretVault::new();

    let fpr = {
        let db =
            std::sync::Arc::new(ferripost_db::DbHandle::open(&db_path, key.clone()).expect("db"));
        let store = SqlitePgpKeyStore::new(std::sync::Arc::clone(&db));
        let info = generate_own_key(&store, &vault, None, None, "tim@me.example", now())
            .expect("generate");
        db.write(|tx|Ok(tx.execute_batch("CREATE TRIGGER reject_rotation BEFORE UPDATE ON pgp_keys_store_own BEGIN SELECT RAISE(ABORT, 'rejected'); END;")?)).expect("install trigger");
        assert!(
            extend_own_key_with_duration(
                &store,
                &vault,
                &info.fingerprint,
                Duration::from_secs(30 * 86400),
                now()
            )
            .is_err()
        );
        assert!(unlock_own_key(&store, &vault, &info.fingerprint).is_some());
        let version: i64 = db
            .read(|c| Ok(c.pragma_query_value(None, "user_version", |r| r.get(0))?))
            .expect("user_version");
        assert_eq!(version, i64::from(ferripost_db::LATEST_VERSION));
        info.fingerprint
    };

    // Reopen fresh DbHandle + SqlitePgpKeyStore and verify key unlocks cleanly.
    let db2 = std::sync::Arc::new(ferripost_db::DbHandle::open(&db_path, key).expect("reopen"));
    let store2 = SqlitePgpKeyStore::new(db2);
    assert_eq!(
        store2
            .reserve_generation(&fpr, 1)
            .expect("reserve after failed write"),
        3
    );
    assert!(store2.own_entry(&fpr).expect("store read").is_some());
    let (secret, passphrase) = unlock_own_key(&store2, &vault, &fpr).expect("unlock after reopen");
    assert!(verify_passphrase(&secret, &passphrase));
}

/// A key as other programs make it, without a post-quantum part.
fn imported_classic_key(store: &MemoryPgpKeyStore, vault: &MemorySecretVault) -> OwnKeyInfo {
    let made = MemoryPgpKeyStore::new();
    let info =
        generate_own_key(&made, vault, None, None, "tim@me.example", now()).expect("generate");
    let (mut key, passphrase) = unlock_own_key(&made, vault, &info.fingerprint).expect("unlock");
    key.secret_subkeys.truncate(1);
    let armored = armor_secret_key(&key).expect("armor");
    import_own_key(store, vault, None, &armored, Some(&passphrase), now()).expect("import")
}

#[test]
fn a_post_quantum_part_can_be_added_later() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let before = imported_classic_key(&store, &vault);
    assert!(!has_post_quantum_subkey(&before.armored_public));

    let after =
        add_post_quantum_subkey(&store, &vault, &before.fingerprint, now()).expect("upgrade");
    assert_eq!(after.fingerprint, before.fingerprint);
    assert!(has_post_quantum_subkey(&after.armored_public));
    let (key, passphrase) = unlock_own_key(&store, &vault, &after.fingerprint).expect("unlock");
    assert!(verify_passphrase(&key, &passphrase), "all parts are locked");
    assert!(is_locked(&key));
    key.verify_bindings().expect("valid bindings");
    assert_eq!(key.secret_subkeys.len(), 2);

    // A second call changes nothing.
    let again = add_post_quantum_subkey(&store, &vault, &before.fingerprint, now()).expect("again");
    assert_eq!(again.armored_public, after.armored_public);

    // Files for other programs leave the new part out.
    let shared = classic_public_key(&after.armored_public).expect("export");
    assert!(!has_post_quantum_subkey(&shared));
    let shared = parse_public_key(shared.as_bytes()).expect("parse");
    shared.verify_bindings().expect("valid bindings");
    assert_eq!(fingerprint_hex(&shared), after.fingerprint);
    assert_eq!(shared.public_subkeys.len(), 1);
}

#[test]
fn a_saved_backup_can_be_imported_like_a_key() {
    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    let info =
        generate_own_key(&store, &vault, None, None, "tim@me.example", now()).expect("generate");
    let (backup, code) =
        export_own_key_backup(&store, &vault, &info.fingerprint, now()).expect("backup");

    let store = MemoryPgpKeyStore::new();
    let vault = MemorySecretVault::new();
    assert!(import_own_key(&store, &vault, None, &backup, None, now()).is_err());
    let typed = format!(" {} ", code.as_str());
    let restored =
        import_own_key(&store, &vault, None, &backup, Some(&typed), now()).expect("restore");
    assert_eq!(restored.fingerprint, info.fingerprint);
}

#[test]
fn a_revoked_key_encrypts_nothing() {
    use pgp::packet::{SignatureConfig, SignatureType};

    let (own, vault) = (MemoryPgpKeyStore::new(), MemorySecretVault::new());
    let address = "lena@example.org";
    let info = generate_own_key(&own, &vault, None, None, address, now()).expect("generate");
    let (secret, passphrase) = unlock_own_key(&own, &vault, &info.fingerprint).expect("unlock");
    let mut public = secret.to_public_key();
    let find = |key: &pgp::composed::SignedPublicKey| {
        let peers = MemoryPgpKeyStore::new();
        let armored = armor_public_key(key).expect("armor");
        // Read again, as a key from a server or a mail is.
        let key = parse_public_key(armored.as_bytes()).expect("parse");
        let _ = upsert_peer_key(&peers, address, &key, PeerKeySource::Wkd, false, now());
        encryption_key_for(&peers, address, now()).expect("store")
    };
    assert!(find(&public).is_some());

    let revocation = SignatureConfig::from_key(
        rand08::thread_rng(),
        &secret.primary_key,
        SignatureType::KeyRevocation,
    )
    .and_then(|config| {
        config.sign_key(
            &secret.primary_key,
            &passphrase.as_str().into(),
            &public.primary_key,
        )
    })
    .expect("revocation");
    public.details.revocation_signatures.push(revocation);
    assert!(find(&public).is_none());
}
