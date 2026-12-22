//! The composition root's service layer: [`LiveAppServices`] implements
//! `ferripost_core::AppServices` backed by the real crates — one shared
//! `Arc<DbHandle>` (SQLCipher, all migrations), the `Arc<EventBus>`, the
//! `SecretVault` (Keychain on disk, `MemoryVault` in tests), the hardened
//! `AppLockManager`, the `HybridSearchEngine` and the mail/Dav/AI domain
//! engines. The shell shares the same handle for local view queries.
//!
//! The DB-backed `MailService`/`CalendarService`/`AiService`/
//! `AccountsService`/`SystemService` implementations run their short WAL
//! reads inside the returned future, the same pattern
//! `ferripost_dav::DbCalendarService` uses; the heavy hybrid search moves its
//! work off the polling thread inside `ferripost_search` itself.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

use super::background::pace::Pace;
use super::background::search_index::SearchIndex;
use super::storage::StorageNotice;
use ferripost_ai::apple_fm::AppleFmSidecar;
use ferripost_ai::providers::registry::ProfileRegistry;
use ferripost_ai::queue::AiQueue;
use ferripost_core::{
    AccountId, AccountsService, AiService, AppError, AppEvent, AppServices, CalendarService,
    ErrorLog, ErrorRecordInput, EventBus, FolderId, Language, MailService, MessageId,
    SearchService, SecurityService, ServiceFuture, SettingsKey, SettingsValue, SharedErrorLog,
    SystemService,
};
use ferripost_db::repos;
use ferripost_db::{DbHandle, vault::SecretVault};
use ferripost_macos::file_picker::{FilePicker, MacOsFilePicker};
use ferripost_macos::notifications::{MacOsNotificationSink, NativeNotification, NotificationSink};
use ferripost_mail::loopback_tls::SqlitePinStore;
use ferripost_mail::{JwzThreadingEngine, RichMimeParser};
use ferripost_search::{HybridSearchEngine, QueryEmbedder};
use ferripost_security::AppLockManager;
use ferripost_security::pgp::keystore::SqlitePgpKeyStore;
use ferripost_security::smime::certstore::SqliteCertStore;
use zeroize::Zeroizing;

/// Maps a `ferripost_dav` repo error into the `rusqlite::Error` channel
/// `DbHandle` closures use. The single shared copy (P2 #2) — `DbError`
/// conversions go through `ferripost_db::DbError::into_rusqlite` directly.
pub(crate) fn dav_sq(error: ferripost_dav::calendar::RepoError) -> rusqlite::Error {
    match error {
        ferripost_dav::calendar::RepoError::Sql(inner) => inner,
        _ => rusqlite::Error::InvalidQuery,
    }
}

fn unavailable<T>(result: Result<T, ferripost_db::DbError>) -> Result<T, AppError> {
    result.map_err(|_| AppError::Unavailable)
}

/// `MailService` over the shared handle: the message IDs of one folder,
/// newest first (the renderer's `[...messages].reverse()` reading order).
struct DbMailService {
    db: Arc<DbHandle>,
}

impl MailService for DbMailService {
    fn messages(&self, folder: FolderId) -> ServiceFuture<'_, Vec<MessageId>> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            let ids = unavailable(db.read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id FROM messages WHERE folder_id = ?1 ORDER BY date DESC, id DESC",
                )?;
                let rows = stmt.query_map([folder.0.get()], |row| row.get::<_, i64>(0))?;
                rows.collect::<Result<Vec<_>, _>>()
            }))?;
            ids.into_iter()
                .map(MessageId::try_from)
                .collect::<Result<Vec<_>, _>>()
        })
    }
}

/// `AiService` over the shared handle: the deterministic extractive summary
/// from `ferripost_ai::triage` — no model dispatch, so it works fully local.
struct DbAiService {
    db: Arc<DbHandle>,
}

impl AiService for DbAiService {
    fn summarize(&self, message: MessageId) -> ServiceFuture<'_, String> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            let input = unavailable(db.read(|conn| {
                ferripost_ai::triage::load_input(conn, message.0.get())
                    .map_err(|_| rusqlite::Error::InvalidQuery)
            }))?
            .ok_or(AppError::InvalidInput)?;
            Ok(ferripost_ai::triage::extractive_summary(
                input.subject.as_deref(),
                Some(&input.body),
            ))
        })
    }
}

/// `AccountsService` over the shared handle, via the typed accounts repo.
struct DbAccountsService {
    db: Arc<DbHandle>,
}

impl AccountsService for DbAccountsService {
    fn accounts(&self) -> ServiceFuture<'_, Vec<AccountId>> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            let records = unavailable(db.read(|conn| {
                repos::list_accounts(conn).map_err(ferripost_db::DbError::into_rusqlite)
            }))?;
            records
                .into_iter()
                .map(|record| AccountId::try_from(record.id))
                .collect::<Result<Vec<_>, _>>()
        })
    }
}

/// The stored string of a typed setting — the exact inverse of
/// `SettingsValue::parse`.
pub(super) fn stored_str(value: SettingsValue) -> Option<&'static str> {
    use ferripost_core::{AiPolicy, KeyLookup, Language, RemoteImages};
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
        SettingsValue::KeyLookup(lookup) => match lookup {
            KeyLookup::WkdAndKeyserver => "wkd+keyserver",
            KeyLookup::Wkd => "wkd",
            KeyLookup::Off => "off",
        },
        SettingsValue::PostQuantum(on) => bool_str(on),
        SettingsValue::AiPolicy(policy) => match policy {
            AiPolicy::Local => "local",
            AiPolicy::All => "all",
            AiPolicy::Off => "off",
        },
    })
}

fn bool_str(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

/// `SystemService` over the shared handle and the settings repo. Every write
/// passes the renderer allowlist (`check_set`) first and publishes
/// `AppEvent::SettingsChanged` after the commit so cached views invalidate.
struct DbSystemService {
    db: Arc<DbHandle>,
    events: Arc<EventBus>,
}

impl SystemService for DbSystemService {
    fn setting(&self, key: SettingsKey) -> ServiceFuture<'_, Option<SettingsValue>> {
        let db = Arc::clone(&self.db);
        Box::pin(async move {
            let raw = unavailable(db.read(|conn| {
                repos::get_setting(conn, key.as_str()).map_err(ferripost_db::DbError::into_rusqlite)
            }))?;
            Ok(raw.and_then(|raw| SettingsValue::parse(key, &raw)))
        })
    }

    fn set(&self, value: SettingsValue) -> ServiceFuture<'_, ()> {
        let db = Arc::clone(&self.db);
        let events = Arc::clone(&self.events);
        Box::pin(async move {
            let key = value.key();
            let Some(stored) = stored_str(value) else {
                // Language(None): reset to the system default by removing the key.
                unavailable(db.write(|tx| {
                    tx.execute("DELETE FROM settings WHERE key = ?1", [key.as_str()])
                }))?;
                events.publish(AppEvent::SettingsChanged(key));
                return Ok(());
            };
            ferripost_core::check_set(key.as_str(), stored)?;
            unavailable(db.write(|tx| {
                repos::set_setting(tx, key.as_str(), stored)
                    .map_err(ferripost_db::DbError::into_rusqlite)
            }))?;
            events.publish(AppEvent::SettingsChanged(key));
            Ok(())
        })
    }
}

/// The live, real-crate backing of `ferripost_core::AppServices`.
///
/// Constructed once at the composition root ([`crate::app::runtime`]) and
/// shared with the views as `Arc<dyn AppServices>`; the concrete engines
/// stay reachable through the accessors for the shell's direct wiring.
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
    /// When mail is sorted, and when the search index grows. Apart from each
    /// other, because a scan the user asked for hurries only the sorting.
    pub(crate) pace: Pace,
    pub(crate) index_pace: Pace,
    pub(crate) error_log: SharedErrorLog,
    mime: RichMimeParser,
    threading: JwzThreadingEngine,
    mail: DbMailService,
    calendar: ferripost_dav::DbCalendarService,
    ai: DbAiService,
    accounts: DbAccountsService,
    system: DbSystemService,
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
    /// (P1-6 — GPUI's foreground executor has no Tokio reactor). `None` in
    /// headless/test boots; set via [`Self::set_tokio`] after construction.
    tokio: Mutex<Option<tokio::runtime::Handle>>,
    storage_notice: Mutex<Option<StorageNotice>>,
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
        let pin_store = Arc::new(SqlitePinStore::new(Arc::clone(&db))?);
        let pgp_key_store = Arc::new(SqlitePgpKeyStore::new(Arc::clone(&db))?);
        let cert_store = Arc::new(SqliteCertStore::new(Arc::clone(&db))?);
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
        let search_index = Arc::new(SearchIndex::new(&root.join("models")));
        let question_model: Arc<dyn QueryEmbedder> = Arc::clone(search_index.model()) as _;
        Ok(Self {
            ai_registry,
            ai_queue,
            apple,
            oauth: super::oauth::Clients::new(&vault),
            outbox: ferripost_mail::outbox::EventDrivenOutboxWorker::new(),
            calendar_sync: super::caldav::CalendarSync::default(),
            mail: DbMailService {
                db: Arc::clone(&db),
            },
            calendar: ferripost_dav::DbCalendarService::new(Arc::clone(&db)),
            ai: DbAiService {
                db: Arc::clone(&db),
            },
            accounts: DbAccountsService {
                db: Arc::clone(&db),
            },
            system: DbSystemService {
                db: Arc::clone(&db),
                events: Arc::clone(&events),
            },
            pin_store,
            pgp_key_store,
            cert_store,
            search: Arc::new(HybridSearchEngine::new(
                Arc::clone(&db),
                Some(question_model),
            )),
            search_index,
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
            mime: RichMimeParser::new(),
            threading: JwzThreadingEngine::new(),
            notification_sink,
            file_picker,
            mail_sessions: super::intake::MailSessions::default(),
            mail_sync: Default::default(),
            key_discovery: super::encryption::KeyDiscovery::default(),
            tokio: Mutex::new(None),
            storage_notice: Mutex::new(None),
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

    /// The hardened app-lock manager (also the `SecurityService`).
    pub fn lock_manager(&self) -> &Arc<AppLockManager> {
        &self.lock
    }

    /// Durable SQLite-backed TOFU TLS pin store (survives restart, keeps
    /// `user_version = 56`).
    pub fn pin_store(&self) -> &Arc<SqlitePinStore> {
        &self.pin_store
    }

    /// Durable SQLite-backed PGP key store (survives restart, keeps
    /// `user_version = 56`).
    pub fn pgp_key_store(&self) -> &Arc<SqlitePgpKeyStore> {
        &self.pgp_key_store
    }

    /// Durable SQLite-backed S/MIME certificate store (survives restart, keeps
    /// `user_version = 56`).
    pub fn cert_store(&self) -> &Arc<SqliteCertStore> {
        &self.cert_store
    }

    /// The hybrid (FTS + vector + fuzzy sender) search engine.
    pub fn search_engine(&self) -> &Arc<HybridSearchEngine> {
        &self.search
    }

    /// The unified MIME parser (`ferripost_mail`).
    pub fn mime_parser(&self) -> &RichMimeParser {
        &self.mime
    }

    /// The JWZ threading engine (`ferripost_mail`).
    pub fn threading_engine(&self) -> &JwzThreadingEngine {
        &self.threading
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

    /// Sets the shared Tokio runtime (P1-6 — called from `boot_live` after
    /// construction so Ferris chat can spawn reqwest streams onto Tokio).
    pub fn set_tokio(&self, runtime: tokio::runtime::Handle) {
        if let Ok(mut slot) = self.tokio.lock() {
            *slot = Some(runtime);
        }
    }

    /// The shared Tokio runtime, if set (P1-6). `None` in headless/test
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

    /// The account records behind the shell's folder tree and pickers, via
    /// the typed repo on the shared handle.
    pub fn account_records(&self) -> Result<Vec<repos::AccountRecord>, AppError> {
        unavailable(
            self.db.read(|conn| {
                repos::list_accounts(conn).map_err(ferripost_db::DbError::into_rusqlite)
            }),
        )
    }

    pub fn calendar_accounts(&self) -> Result<Vec<(i64, String)>, AppError> {
        unavailable(self.db.read(|conn| {
            let mut query = conn.prepare("SELECT id, name FROM cal_accounts ORDER BY id")?;
            query
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        }))
    }

    /// The calendar summaries behind the calendar panes, via the
    /// `ferripost_dav` calendar repo on the shared handle.
    pub fn calendar_summaries(&self) -> Result<Vec<crate::calendar_ui::CalendarSummary>, AppError> {
        let accounts = self.calendar_accounts()?;
        let mut summaries = Vec::new();
        for account in accounts {
            let (rows, organizer) = unavailable(self.db.read(|conn| {
                let origin = ferripost_dav::calendar::repo::get_cal_account(conn, account.0)
                    .map_err(dav_sq)?;
                let rows = ferripost_dav::calendar::repo::list_calendars(conn, account.0)
                    .map_err(dav_sq)?;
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

impl AppServices for LiveAppServices {
    fn mail(&self) -> &dyn MailService {
        &self.mail
    }

    fn calendar(&self) -> &dyn CalendarService {
        &self.calendar
    }

    fn ai(&self) -> &dyn AiService {
        &self.ai
    }

    fn security(&self) -> &dyn SecurityService {
        &*self.lock
    }

    fn search(&self) -> &dyn SearchService {
        &*self.search
    }

    fn accounts(&self) -> &dyn AccountsService {
        &self.accounts
    }

    fn system(&self) -> &dyn SystemService {
        &self.system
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
                NotificationKind::Mail => language.pick("Neue E-Mail", "New email"),
                NotificationKind::Calendar => {
                    language.pick("Anstehende Erinnerung", "Upcoming reminder")
                }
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
