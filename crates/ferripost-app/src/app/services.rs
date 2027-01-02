//! What the running app shares between its window and its background work:
//! one database handle (SQLCipher, all migrations), the event bus, the vault
//! (Keychain on disk, `MemoryVault` in tests), the app lock, the search engine
//! and the mail, calendar and AI engines.

use ferripost_core::i18n::{StringKey, t};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

use super::background::attachment_texts::AttachmentTexts;
use super::background::pace::Pace;
use super::background::search_index::SearchIndex;
use super::background::speech::Speech;
use super::storage::StorageNotice;
use ferripost_ai::apple_fm::AppleFmSidecar;
use ferripost_ai::providers::registry::ProfileRegistry;
use ferripost_ai::queue::AiQueue;
use ferripost_core::{
    AppError, ErrorLog, ErrorRecordInput, EventBus, Language, LanguageDefault, ORG_CONFIG,
    SettingsValue, SharedErrorLog,
};
use ferripost_db::repos;
use ferripost_db::{DbHandle, vault::SecretVault};
use ferripost_macos::file_picker::{FilePicker, MacOsFilePicker};
use ferripost_macos::notifications::{MacOsNotificationSink, NativeNotification, NotificationSink};
use ferripost_mail::loopback_tls::SqlitePinStore;
use ferripost_search::{HybridSearchEngine, QueryEmbedder};
use ferripost_security::AppLockManager;
use ferripost_security::pgp::keystore::SqlitePgpKeyStore;
use ferripost_security::smime::certstore::SqliteCertStore;
use zeroize::Zeroizing;

fn unavailable<T>(result: Result<T, ferripost_db::DbError>) -> Result<T, AppError> {
    result.map_err(|_| AppError::Unavailable)
}

/// The stored string of a typed setting — the exact inverse of
/// `SettingsValue::parse`.
pub(super) fn stored_str(value: SettingsValue) -> Option<&'static str> {
    use ferripost_core::{Language, RemoteImages};
    Some(match value {
        SettingsValue::Language(language) => match language {
            Some(Language::De) => "de",
            Some(Language::En) => "en",
            // `None` means "system default": the key is removed, not stored.
            None => return None,
        },
        SettingsValue::SidebarOpen(on) => bool_str(on),
        SettingsValue::ShowList(on) => bool_str(on),
        SettingsValue::ShowRail(on) => bool_str(on),
        SettingsValue::LocalOnly(on) => bool_str(on),
        SettingsValue::RemoteImagesDefault(remote) => match remote {
            RemoteImages::Allow => "1",
            RemoteImages::Block => "0",
        },
        SettingsValue::EncryptDefault(on) => bool_str(on),
        SettingsValue::Autocrypt(on) => bool_str(on),
        SettingsValue::KeyLookup(lookup) => lookup.as_str(),
        SettingsValue::PostQuantum(on) => bool_str(on),
        SettingsValue::AiPolicy(policy) => policy.as_str(),
    })
}

fn bool_str(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

/// Constructed once at the composition root ([`crate::app::runtime`]) and
/// shared with the views.
pub struct LiveAppServices {
    pub(super) oauth: super::oauth::Clients,
    pub(crate) outbox: ferripost_mail::outbox::EventDrivenOutboxWorker,
    pub(crate) calendar_sync: super::caldav::CalendarSync,
    db: Arc<DbHandle>,
    events: Arc<EventBus>,
    vault: Arc<dyn SecretVault>,
    lock: Arc<AppLockManager>,
    pin_store: Arc<SqlitePinStore>,
    pgp_key_store: Arc<SqlitePgpKeyStore>,
    cert_store: Arc<SqliteCertStore>,
    search: Arc<HybridSearchEngine>,
    pub(crate) search_index: Arc<SearchIndex>,
    pub(crate) attachment_texts: AttachmentTexts,
    pub(crate) speech: Arc<Speech>,
    /// When mail is sorted, and when the search index grows. Apart from each
    /// other, because a scan the user asked for hurries only the sorting.
    pub(crate) pace: Pace,
    pub(crate) index_pace: Pace,
    pub(crate) error_log: SharedErrorLog,
    /// Providers and keys; views and background work share one instance, so a
    /// privacy switch applies to both at once.
    ai_registry: Arc<ProfileRegistry>,
    ai_queue: Arc<AiQueue>,
    /// The Mac's own model, if the app comes with the helper for it.
    pub(super) apple: Option<Arc<AppleFmSidecar>>,
    notification_sink: Arc<dyn NotificationSink>,
    file_picker: Arc<dyn FilePicker>,
    mail_sessions: super::intake::MailSessions,
    pub(super) mail_sync: super::mail_sync_state::MailSyncStates,
    pub(super) key_discovery: super::encryption::KeyDiscovery,
    /// The shared Tokio runtime for spawning reqwest-based AI chat streams
    /// (GPUI's foreground executor has no Tokio reactor). `None` in
    /// headless/test boots; set via [`Self::set_tokio`] after construction.
    tokio: Mutex<Option<tokio::runtime::Handle>>,
    storage_notice: Mutex<Option<StorageNotice>>,
    /// The window knows that the disk is full.
    pub(super) disk_full_told: AtomicBool,
    /// The app crashed the last time, and the window has not said so yet.
    pub(crate) crashed: AtomicBool,
}

impl LiveAppServices {
    pub fn new(
        db: Arc<DbHandle>,
        events: Arc<EventBus>,
        vault: Arc<dyn SecretVault>,
        lock: Arc<AppLockManager>,
        root: &Path,
    ) -> Result<Self, AppError> {
        Self::with_platform(
            db,
            events,
            vault,
            lock,
            root,
            Arc::new(MacOsNotificationSink::new()),
            Arc::new(MacOsFilePicker::new()),
        )
    }

    /// The injectable constructor: tests swap the native notification sink
    /// and file picker for `RecordingNotificationSink`/`StubFilePicker`
    /// doubles; production keeps the macOS defaults from [`Self::new`].
    pub fn with_platform(
        db: Arc<DbHandle>,
        events: Arc<EventBus>,
        vault: Arc<dyn SecretVault>,
        lock: Arc<AppLockManager>,
        root: &Path,
        notification_sink: Arc<dyn NotificationSink>,
        file_picker: Arc<dyn FilePicker>,
    ) -> Result<Self, AppError> {
        let pin_store = Arc::new(SqlitePinStore::new(Arc::clone(&db)));
        let pgp_key_store = Arc::new(SqlitePgpKeyStore::new(Arc::clone(&db)));
        let cert_store = Arc::new(SqliteCertStore::new(Arc::clone(&db)));
        // An unreadable setting counts as local only.
        let local_only = db
            .read_err(|conn| repos::get_setting(conn, "privacy.localOnly"))
            .map_or(true, |value| value.is_some_and(|value| value != "0"));
        let ai_registry = Arc::new(ProfileRegistry::new(
            Arc::clone(&db),
            Arc::clone(&vault),
            Arc::new(AtomicBool::new(local_only)),
        ));
        let apple =
            AppleFmSidecar::default_binary_path().map(|path| Arc::new(AppleFmSidecar::new(path)));
        let ai_queue = Arc::new(AiQueue::new(
            Arc::clone(&db),
            Arc::clone(&ai_registry),
            apple.clone(),
        ));
        let models = root.join("models");
        let search_index = Arc::new(SearchIndex::new(&models));
        let speech = Arc::new(Speech::new(&models));
        let question_model: Arc<dyn QueryEmbedder> = Arc::clone(search_index.model()) as _;
        Ok(Self {
            ai_registry,
            ai_queue,
            apple,
            oauth: super::oauth::Clients::new(&vault),
            outbox: ferripost_mail::outbox::EventDrivenOutboxWorker::new(),
            calendar_sync: super::caldav::CalendarSync::default(),
            pin_store,
            pgp_key_store,
            cert_store,
            search: Arc::new(HybridSearchEngine::new(
                Arc::clone(&db),
                Some(question_model),
            )),
            search_index,
            attachment_texts: AttachmentTexts::default(),
            speech,
            pace: Pace::default(),
            index_pace: Pace::default(),
            error_log: Arc::new(Mutex::new(ErrorLog::open(
                root.join("errors.json"),
                env!("CARGO_PKG_VERSION"),
            ))),
            db,
            events,
            vault,
            lock,
            notification_sink,
            file_picker,
            mail_sessions: super::intake::MailSessions::default(),
            mail_sync: Default::default(),
            key_discovery: super::encryption::KeyDiscovery::default(),
            tokio: Mutex::new(None),
            storage_notice: Mutex::new(None),
            disk_full_told: AtomicBool::new(false),
            crashed: AtomicBool::new(false),
        })
    }

    /// Remembers an error for "Report a problem".
    pub fn record_error(&self, input: ErrorRecordInput) {
        self.error_log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(input, chrono::Local::now().timestamp_millis());
    }

    /// Kept until the window shows it. It may only open later.
    pub(crate) fn set_storage_notice(&self, notice: StorageNotice) {
        *self
            .storage_notice
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(notice);
    }

    pub(crate) fn take_storage_notice(&self) -> Option<StorageNotice> {
        self.storage_notice
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// The one shared database handle (SQLCipher, WAL, all migrations).
    pub fn db(&self) -> &Arc<DbHandle> {
        &self.db
    }

    pub fn ai_registry(&self) -> &Arc<ProfileRegistry> {
        &self.ai_registry
    }

    /// Connections for mail the user is waiting for.
    pub(crate) fn mail_sessions(&self) -> &super::intake::MailSessions {
        &self.mail_sessions
    }

    /// Sorts new mail in the background.
    pub fn ai_queue(&self) -> &Arc<AiQueue> {
        &self.ai_queue
    }

    /// The invalidation bus views subscribe to.
    pub fn events(&self) -> &Arc<EventBus> {
        &self.events
    }

    /// The secret vault (Keychain on disk, `MemoryVault` in tests).
    pub fn vault(&self) -> &Arc<dyn SecretVault> {
        &self.vault
    }

    /// The hardened app-lock manager.
    pub fn lock_manager(&self) -> &Arc<AppLockManager> {
        &self.lock
    }

    /// Durable SQLite-backed TOFU TLS pin store (survives a restart).
    pub fn pin_store(&self) -> &Arc<SqlitePinStore> {
        &self.pin_store
    }

    /// Durable SQLite-backed PGP key store (survives a restart).
    pub fn pgp_key_store(&self) -> &Arc<SqlitePgpKeyStore> {
        &self.pgp_key_store
    }

    /// Durable SQLite-backed S/MIME certificate store (survives a restart).
    pub fn cert_store(&self) -> &Arc<SqliteCertStore> {
        &self.cert_store
    }

    /// The hybrid (FTS + vector + fuzzy sender) search engine.
    pub fn search_engine(&self) -> &Arc<HybridSearchEngine> {
        &self.search
    }

    /// The native notification sink (macOS `UNUserNotificationCenter` in
    /// production, a recording double in tests).
    pub fn notification_sink(&self) -> &Arc<dyn NotificationSink> {
        &self.notification_sink
    }

    /// The bounded attachment picker (macOS `NSOpenPanel` in production, a
    /// stub double in tests).
    pub fn file_picker(&self) -> &Arc<dyn FilePicker> {
        &self.file_picker
    }

    /// Sets the shared Tokio runtime (called from `boot_live` after
    /// construction so Ferris chat can spawn reqwest streams onto Tokio).
    pub fn set_tokio(&self, runtime: tokio::runtime::Handle) {
        if let Ok(mut slot) = self.tokio.lock() {
            *slot = Some(runtime);
        }
    }

    /// The shared Tokio runtime, if set. `None` in headless/test
    /// boots — callers fall back cleanly.
    pub fn tokio(&self) -> Option<tokio::runtime::Handle> {
        self.tokio.lock().ok().and_then(|slot| slot.clone())
    }

    /// Delivers one notification through the lock gate: the content is
    /// masked FIRST (so no unmasked subject/sender ever reaches the OS
    /// while locked), then handed to the native sink. Fail-closed: a sink
    /// failure (e.g. unbundled dev binary) propagates as `Err`.
    pub fn deliver_notification(
        &self,
        kind: NotificationKind,
        hide_content_setting: bool,
        notification: NativeNotification,
    ) -> Result<NotificationContent, AppError> {
        // Authorization may block while the screen locks. Mask only afterwards.
        self.notification_sink.authorize()?;
        let english = self
            .db
            .read_err(|conn| repos::get_setting(conn, "ui.language"))
            .is_ok_and(|value| value.as_deref() == Some("en"));
        let language = if english { Language::En } else { Language::De };
        let gated = gate_notification(
            &self.lock,
            language,
            hide_content_setting,
            kind,
            &notification.title,
            &notification.body,
        );
        self.notification_sink.deliver(&NativeNotification {
            title: gated.title.clone(),
            body: gated.body.clone(),
            subtitle: notification.subtitle.filter(|_| !gated.masked),
            button: notification.button.filter(|_| !gated.masked),
            ..notification
        })?;
        Ok(gated)
    }

    /// The language of the interface, also while the app is locked.
    pub fn language(&self) -> Language {
        let stored = self
            .db
            .read(|conn| repos::get_setting(conn, "ui.language"))
            .ok()
            .flatten();
        match stored.as_deref() {
            Some("de") => Language::De,
            Some("en") => Language::En,
            _ => match ORG_CONFIG.defaults.as_ref().and_then(|d| d.language) {
                Some(LanguageDefault::De) => Language::De,
                _ => Language::En,
            },
        }
    }

    /// The account records behind the shell's folder tree and pickers, via
    /// the typed repo on the shared handle.
    pub fn account_records(&self) -> Result<Vec<repos::AccountRecord>, AppError> {
        unavailable(self.db.read(repos::list_accounts))
    }

    /// Who a mail of an account comes from. A mail that was written as an
    /// address that is no longer set up is refused.
    pub(crate) fn sender_of(
        &self,
        account_id: i64,
        from: Option<String>,
    ) -> Result<repos::Sender, AppError> {
        let sender = |conn: &_| repos::sender_of_mail(conn, account_id, from.as_deref());
        unavailable(self.db.read(sender))?.ok_or(AppError::PolicyDenied)
    }

    pub fn calendar_accounts(&self) -> Result<Vec<(i64, String)>, AppError> {
        unavailable(self.db.read(|conn| {
            let mut query = conn.prepare("SELECT id, name FROM cal_accounts ORDER BY id")?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        }))
    }

    /// The calendar summaries behind the calendar panes, via the
    /// `ferripost_dav` calendar repo on the shared handle.
    pub fn calendar_summaries(&self) -> Result<Vec<crate::calendar_ui::CalendarSummary>, AppError> {
        let accounts = self.calendar_accounts()?;
        let mut summaries = Vec::new();
        for account in accounts {
            let (rows, organizer) = unavailable(self.db.read(|conn| {
                let origin = ferripost_dav::calendar::repo::get_cal_account(conn, account.0)?;
                let rows = ferripost_dav::calendar::repo::list_calendars(conn, account.0)?;
                let organizer = match &origin {
                    Some(account) => ferripost_dav::itip::own_address_of(conn, account)?,
                    None => None,
                };
                Ok((rows, organizer))
            }))?;
            summaries.extend(rows.into_iter().map(|row| {
                crate::calendar_ui::CalendarSummary {
                    organizer: organizer.clone(),
                    id: row.id,
                    account_id: row.account_id,
                    display_name: row.display_name,
                    color: row.color,
                    read_only: row.read_only,
                    visible: row.visible,
                    order: row.sort_order,
                    components: row
                        .components
                        .split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(str::to_owned)
                        .collect(),
                }
            }));
        }
        Ok(summaries)
    }
}

/// Apply the same notification masking policy to mail and calendar reminders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotificationKind {
    Mail,
    Calendar,
}

/// The visible content of one notification after the lock gate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotificationContent {
    pub title: String,
    pub body: String,
    /// Whether the content was replaced by the generic placeholder.
    pub masked: bool,
}

/// Applies `AppLockManager::should_mask_notifications` to one notification.
/// While the app is locked — or the user hides notification content — both
/// mail and calendar reminders degrade to the generic app placeholder, so no
/// subject, sender or event title ever reaches the lock screen.
pub fn gate_notification(
    lock: &AppLockManager,
    language: Language,
    hide_content_setting: bool,
    kind: NotificationKind,
    title: &str,
    body: &str,
) -> NotificationContent {
    if lock.should_mask_notifications(hide_content_setting) {
        return NotificationContent {
            title: "Ferripost".to_owned(),
            body: match kind {
                NotificationKind::Mail => t(language, StringKey::NotifyHiddenMail),
                NotificationKind::Calendar => t(language, StringKey::NotifyHiddenReminder),
            }
            .to_owned(),
            masked: true,
        };
    }
    NotificationContent {
        title: title.to_owned(),
        body: body.to_owned(),
        masked: false,
    }
}

/// Loads the 32-byte SQLCipher database key from the vault, creating and
/// persisting a fresh random one on first run.
///
/// Fail-closed: a vault failure or a malformed stored key is an error — there
/// is NO plaintext-database fallback (`crates/ARCHITECTURE.md`).
pub fn load_or_create_db_key(
    vault: &dyn SecretVault,
    label: &str,
    database: &std::path::Path,
) -> Result<ferripost_db::DbKey, AppError> {
    match vault.get(label).map_err(|_| AppError::Unavailable)? {
        Some(secret) => {
            let bytes: [u8; 32] = secret
                .as_slice()
                .try_into()
                .map_err(|_| AppError::PolicyDenied)?;
            Ok(Zeroizing::new(bytes))
        }
        None => {
            // A new key would make the copies unreadable too.
            if database.try_exists().map_err(|_| AppError::Unavailable)?
                || ferripost_db::has_safety_copy(database)
            {
                return Err(AppError::PolicyDenied);
            }
            let mut key = Zeroizing::new([0_u8; 32]);
            fill_random(key.as_mut())?;
            vault
                .put(label, Zeroizing::new(key.to_vec()))
                .map_err(|_| AppError::Unavailable)?;
            Ok(key)
        }
    }
}

/// Fills a buffer with OS randomness (`/dev/urandom` on macOS).
fn fill_random(buffer: &mut [u8]) -> Result<(), AppError> {
    use std::io::Read;
    let mut random = std::fs::File::open("/dev/urandom").map_err(|_| AppError::Unavailable)?;
    random.read_exact(buffer).map_err(|_| AppError::Unavailable)
}
