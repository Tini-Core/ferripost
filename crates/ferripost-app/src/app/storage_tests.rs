use ferripost_db::vault::{MemoryVault, SecretVault};
use gpui::{AppContext as _, TestAppContext};

use super::*;
use crate::app::runtime::{AppDataDirs, AppRuntime, DB_KEY_LABEL};

type Vault = Arc<dyn SecretVault>;

fn profile() -> (tempfile::TempDir, AppDataDirs, Vault) {
    let dir = tempfile::tempdir().expect("dir");
    let dirs = AppDataDirs::at(dir.path().canonicalize().expect("path"));
    (dir, dirs, Arc::new(MemoryVault::default()))
}

fn boot(dirs: &AppDataDirs, vault: &Vault) -> Result<AppRuntime, AppError> {
    AppRuntime::boot(dirs.clone(), Arc::clone(vault), Vec::new(), true)
}

fn reason(result: Result<AppRuntime, AppError>) -> String {
    match result.err().expect("must not start") {
        AppError::User(error) => error.en,
        other => panic!("no explanation: {other}"),
    }
}

#[gpui::test]
fn a_repaired_storage_is_announced_until_the_user_closes_it(cx: &mut TestAppContext) {
    let (_dir, dirs, vault) = profile();
    let runtime = boot(&dirs, &vault).expect("first start");
    runtime.services.db().save_safety_copy().expect("copy");
    drop(runtime);
    std::fs::write(dirs.database(), vec![0xAA; 8192]).expect("damage");

    let runtime = boot(&dirs, &vault).expect("repaired");
    let shell =
        cx.new(|cx| Shell::with_services(cx, runtime.services.clone(), runtime.scheduler.clone()));
    shell.read_with(cx, |shell, _| {
        let toast = shell.toasts.current.as_ref().expect("announced");
        assert_eq!(toast.id, STORAGE_TOAST);
        assert_eq!(toast.kind, ToastKind::Error);
        assert!(toast.text.contains("safety copy of 20"), "{}", toast.text);
    });
}

#[test]
fn a_start_that_fails_says_why_and_deletes_nothing() {
    let (_dir, dirs, vault) = profile();
    std::fs::write(dirs.database(), vec![0xAA; 8192]).expect("damage");
    let text = reason(boot(&dirs, &vault));
    assert!(text.contains("Keychain"), "{text}");
    assert!(text.contains(&dirs.database().display().to_string()));

    vault
        .put(DB_KEY_LABEL, zeroize::Zeroizing::new(vec![1; 32]))
        .expect("key");
    let text = reason(boot(&dirs, &vault));
    assert!(text.contains("no safety copy"), "{text}");
    assert_eq!(std::fs::read(dirs.database()).expect("file"), [0xAA; 8192]);
}

#[test]
fn a_lost_key_is_not_replaced_while_there_is_a_copy() {
    let (_dir, dirs, vault) = profile();
    let runtime = boot(&dirs, &vault).expect("first start");
    runtime.services.db().save_safety_copy().expect("copy");
    drop(runtime);
    std::fs::remove_file(dirs.database()).expect("removed");
    vault.remove(DB_KEY_LABEL).expect("removed");
    assert!(reason(boot(&dirs, &vault)).contains("Keychain"));
    assert!(vault.get(DB_KEY_LABEL).expect("vault").is_none());
}

#[tokio::test]
async fn a_copy_is_made_after_the_start() {
    let (_dir, dirs, vault) = profile();
    let runtime = boot(&dirs, &vault).expect("start");
    let services = Arc::clone(&runtime.services);
    assert_eq!(services.db().safety_copy_time(), None);
    let cancel = CancellationToken::new();
    let stage = tokio::spawn(keep_copies(
        Arc::clone(&services),
        cancel.clone(),
        Duration::ZERO,
    ));
    while services.db().safety_copy_time().is_none() {
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(!stage.is_finished());
    }
    cancel.cancel();
    stage.await.expect("stopped");
}
