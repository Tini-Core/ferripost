//! Carries out what the user does with keys and certificates in the settings.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{AccountId, AppError};
use ferripost_security::pgp::keystore::{
    KeyOrigin, PeerKeySource, PgpKeyStore, add_post_quantum_subkey, classic_public_key,
    delete_own_key, export_own_key_backup, extend_own_key, generate_own_key,
    has_post_quantum_subkey, import_own_key, import_peer_key,
};
use ferripost_security::smime::certstore::{CertStore, delete_own_cert, import_p12};
use gpui::Context;
use zeroize::Zeroizing;

use super::services::LiveAppServices;
use crate::settings_ui::{KeyAction, OwnPgpKeyView, PeerPgpKeyView, SmimeCertView};
use crate::shell::Shell;

impl Shell {
    pub(super) fn handle_key_action(&mut self, action: KeyAction, cx: &mut Context<Self>) {
        let target = match &action {
            KeyAction::SaveBackup(fingerprint) => Some((
                home_folder("Documents"),
                format!("ferripost-key-{}.asc", tail(fingerprint, 8)),
            )),
            KeyAction::SavePublic(fingerprint) => Some((
                home_folder("Downloads"),
                format!("{}.asc", tail(fingerprint, 16)),
            )),
            _ => None,
        };
        let target = target.map(|(folder, name)| cx.prompt_for_new_path(&folder, Some(&name)));
        let services = Arc::clone(&self.services);
        cx.spawn(async move |shell, cx| {
            let path = match target {
                Some(target) => match target.await {
                    Ok(Ok(Some(path))) => Some(path),
                    _ => return,
                },
                None => None,
            };
            let done = action.clone();
            let result = cx
                .background_executor()
                .spawn(async move { run(&services, done, path.as_deref()) })
                .await;
            let _ = shell.update(cx, |shell, cx| {
                let lang = shell.state.read(cx).language;
                let (recovery, error) = match result {
                    Ok(recovery) => (recovery, None),
                    Err(AppError::User(error)) => (None, Some(error.localized(lang).to_owned())),
                    Err(_) => (None, Some(t(lang, StringKey::KeyActionFailed).to_owned())),
                };
                let opens_mail = matches!(
                    action,
                    KeyAction::ImportOwn { .. } | KeyAction::ImportCertificate { .. }
                );
                if opens_mail && error.is_none() {
                    shell.retry_undecrypted_mail(cx);
                }
                shell.settings.update(cx, |view, _| {
                    view.keys.finished(&action, error);
                    if let (Some(code), KeyAction::SaveBackup(fingerprint)) = (recovery, &action) {
                        view.keys.recovery = Some((fingerprint.clone(), code));
                    }
                });
                shell.hydrate_settings_panels(cx);
            });
        })
        .detach();
    }
}

/// The own keys, the keys of others and the certificates, as the settings
/// show them.
pub(super) type StoredKeys = (Vec<OwnPgpKeyView>, Vec<PeerPgpKeyView>, Vec<SmimeCertView>);

pub(super) fn stored_keys(services: &LiveAppServices) -> Result<StoredKeys, AppError> {
    let own = services.pgp_key_store().list_own()?.into_iter();
    let own = own.map(|key| OwnPgpKeyView {
        account_id: key.account_id.map(|id| id.0.get()),
        backed_up: key.backed_up_at.is_some(),
        expired: key.expires_at.is_some_and(|at| at <= SystemTime::now()),
        expires: key.expires_at.map(local_day),
        imported: key.origin == KeyOrigin::Imported,
        has_pq: has_post_quantum_subkey(&key.armored_public),
        fingerprint: key.fingerprint,
    });
    let peers = services.pgp_key_store().list_peers()?.into_iter();
    let peers = peers.map(|key| PeerPgpKeyView {
        address: key.address,
        fingerprint: key.fingerprint,
        source: match key.source {
            PeerKeySource::Autocrypt => StringKey::PgpSourceAutocrypt,
            PeerKeySource::Manual => StringKey::PgpSourceManual,
            PeerKeySource::Wkd => StringKey::PgpSourceWkd,
            PeerKeySource::Keyserver => StringKey::PgpSourceKeyserver,
        },
    });
    let certificates = services.cert_store().list_own()?.into_iter();
    let certificates = certificates.map(|certificate| SmimeCertView {
        fingerprint: certificate.fingerprint,
        name: if certificate.addresses.is_empty() {
            certificate.subject
        } else {
            certificate.addresses.join(", ")
        },
        issuer: common_name(&certificate.issuer).to_owned(),
        valid_until: local_day(certificate.not_after),
    });
    Ok((own.collect(), peers.collect(), certificates.collect()))
}

fn local_day(time: SystemTime) -> chrono::NaiveDate {
    chrono::DateTime::<chrono::Local>::from(time).date_naive()
}

/// The `CN` of a certificate name, or all of it.
fn common_name(name: &str) -> &str {
    let part = name
        .split("CN=")
        .nth(1)
        .and_then(|rest| rest.split(',').next());
    part.unwrap_or(name)
}

/// Returns the recovery code of a saved backup.
fn run(
    services: &LiveAppServices,
    action: KeyAction,
    path: Option<&Path>,
) -> Result<Option<Zeroizing<String>>, AppError> {
    let store = services.pgp_key_store();
    let store = store.as_ref();
    let vault = services.vault();
    let vault = vault.as_ref();
    let now = SystemTime::now();
    let account_id = |id: i64| AccountId::try_from(id).map_err(|_| AppError::InvalidInput);
    match action {
        KeyAction::Generate { account } => {
            let accounts = services.account_records()?;
            let owner = accounts
                .iter()
                .find(|a| a.id == account)
                .ok_or(AppError::InvalidInput)?;
            let id = Some(account_id(account)?);
            let name = Some(owner.account_name.as_str());
            generate_own_key(store, vault, id, name, &owner.email, now)?;
        }
        KeyAction::ImportOwn {
            account,
            armored,
            password,
        } => {
            let password = (!password.is_empty()).then_some(password.as_str());
            let id = Some(account_id(account)?);
            import_own_key(store, vault, id, &armored, password, now)?;
        }
        KeyAction::ImportContact { armored } => {
            import_peer_key(store, &armored, now)?;
        }
        KeyAction::SaveBackup(fingerprint) => {
            let path = path.ok_or(AppError::InvalidInput)?;
            let (armored, code) = export_own_key_backup(store, vault, &fingerprint, now)?;
            write_private(path, armored.as_bytes())?;
            return Ok(Some(code));
        }
        KeyAction::SavePublic(fingerprint) => {
            let path = path.ok_or(AppError::InvalidInput)?;
            let key = store
                .own_entry(&fingerprint)?
                .ok_or(AppError::InvalidInput)?;
            let armored = classic_public_key(&key.info.armored_public)?;
            std::fs::write(path, armored).map_err(|_| AppError::Unavailable)?;
        }
        KeyAction::Extend(fingerprint) => {
            extend_own_key(store, vault, &fingerprint)?;
        }
        KeyAction::AddPostQuantum(fingerprint) => {
            add_post_quantum_subkey(store, vault, &fingerprint, now)?;
        }
        KeyAction::Delete(fingerprint) => delete_own_key(store, vault, &fingerprint)?,
        KeyAction::ImportCertificate { data, password } => {
            let certificates = services.cert_store();
            import_p12(certificates.as_ref(), vault, &data, &password, None)?;
        }
        KeyAction::DeleteCertificate(fingerprint) => {
            delete_own_cert(services.cert_store().as_ref(), vault, &fingerprint)?;
        }
    }
    Ok(None)
}

/// Writes a file that only the user can read.
fn write_private(path: &Path, content: &[u8]) -> Result<(), AppError> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        options.mode(0o600);
        if path.exists() {
            // `mode` only counts for new files.
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(|_| AppError::Unavailable)?;
        }
    }
    options
        .open(path)
        .and_then(|mut file| file.write_all(content))
        .map_err(|_| AppError::Unavailable)
}

fn tail(fingerprint: &str, len: usize) -> &str {
    fingerprint
        .get(fingerprint.len().saturating_sub(len)..)
        .unwrap_or(fingerprint)
}

/// A folder in the user's home, or the home itself.
pub(super) fn home_folder(name: &str) -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let folder = home.join(name);
    if folder.is_dir() { folder } else { home }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_security::smime::certstore::{OwnCertEntry, OwnCertInfo};

    #[cfg(unix)]
    #[test]
    fn a_backup_is_only_readable_by_the_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("key.asc");
        std::fs::write(&path, "an older and longer file").expect("seed");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("mode");
        write_private(&path, b"backup").expect("write");
        assert_eq!(std::fs::read(&path).expect("read"), b"backup");
        let mode = std::fs::metadata(&path).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[gpui::test]
    fn keys_are_made_and_removed_from_the_settings(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("folder");
        let (services, _lock, db) =
            crate::app::wiring_tests::test_services(&dir).expect("services");
        crate::app::wiring_tests::seed_mail(&db).expect("mail");
        let (shell, cx) = crate::app::wiring_tests::test_shell(cx, services.clone());
        cx.run_until_parked();
        let settings = shell.read_with(cx, |shell, _| shell.settings.clone());
        let account = settings.read_with(cx, |view, _| view.state.accounts[0].id as i64);
        let act = |action: KeyAction, cx: &mut gpui::VisualTestContext| {
            shell.update(cx, |shell, cx| shell.handle_key_action(action, cx));
            cx.run_until_parked();
        };

        act(
            KeyAction::ImportOwn {
                account,
                armored: Zeroizing::new("no key at all".to_owned()),
                password: Default::default(),
            },
            cx,
        );
        settings.read_with(cx, |view, _| {
            assert_eq!(view.keys.error.as_deref(), Some("Not a valid OpenPGP key"));
            assert!(view.own_pgp_keys.is_empty());
        });

        act(KeyAction::Generate { account }, cx);
        let fingerprint = settings.read_with(cx, |view, _| {
            assert_eq!(view.keys.error, None, "a success clears the old error");
            let key = &view.own_pgp_keys[0];
            assert!(key.has_pq && !key.backed_up && !key.imported);
            key.fingerprint.clone()
        });

        act(KeyAction::Delete(fingerprint), cx);
        settings.read_with(cx, |view, _| assert!(view.own_pgp_keys.is_empty()));
    }

    #[test]
    fn a_saved_backup_reports_its_recovery_code() {
        let dir = tempfile::tempdir().expect("folder");
        let (services, _lock, db) =
            crate::app::wiring_tests::test_services(&dir).expect("services");
        let (account, ..) = crate::app::wiring_tests::seed_mail(&db).expect("mail");
        run(&services, KeyAction::Generate { account }, None).expect("generate");
        let fingerprint = services.pgp_key_store().list_own().expect("list")[0]
            .fingerprint
            .clone();
        let path = dir.path().join("key.asc");
        let backup = KeyAction::SaveBackup(fingerprint);
        assert!(run(&services, backup.clone(), None).is_err(), "no file");
        let code = run(&services, backup, Some(&path))
            .expect("save")
            .expect("code");
        assert!(
            services.pgp_key_store().list_own().expect("list")[0]
                .backed_up_at
                .is_some()
        );

        let restore = KeyAction::ImportOwn {
            account,
            armored: Zeroizing::new(std::fs::read_to_string(&path).expect("read")),
            password: code,
        };
        run(&services, restore, None).expect("restore");
    }

    #[test]
    fn a_deleted_certificate_takes_its_secret_along() {
        let dir = tempfile::tempdir().expect("folder");
        let (services, _lock, _db) =
            crate::app::wiring_tests::test_services(&dir).expect("services");
        let label = "smime.seal.TEST.v1";
        let store = services.cert_store();
        store
            .put_own(OwnCertEntry {
                info: OwnCertInfo {
                    fingerprint: "TEST".to_owned(),
                    account_id: None,
                    addresses: Vec::new(),
                    subject: "CN=Test".to_owned(),
                    issuer: "CN=Test".to_owned(),
                    not_after: SystemTime::now(),
                },
                cert_der: Vec::new(),
                chain_der: Vec::new(),
                sealed_key: Vec::new(),
                seal_version: 1,
            })
            .expect("certificate");
        services
            .vault()
            .put(label, Zeroizing::new(vec![7; 32]))
            .expect("secret");
        run(
            &services,
            KeyAction::DeleteCertificate("TEST".to_owned()),
            None,
        )
        .expect("delete");
        assert!(store.list_own().expect("list").is_empty());
        assert!(services.vault().get(label).expect("vault").is_none());
    }

    #[test]
    fn unreadable_keys_are_not_shown_as_no_keys() {
        let dir = tempfile::tempdir().expect("folder");
        let (services, _lock, db) =
            crate::app::wiring_tests::test_services(&dir).expect("services");
        assert!(stored_keys(&services).is_ok());
        db.write(|tx| Ok(tx.execute_batch("DROP TABLE pgp_keys_store_own")?))
            .expect("break");
        assert!(stored_keys(&services).is_err());
    }

    #[test]
    fn file_names_use_the_end_of_the_fingerprint() {
        assert_eq!(tail("0123456789ABCDEF", 8), "89ABCDEF");
        assert_eq!(tail("AB", 8), "AB");
    }
}
