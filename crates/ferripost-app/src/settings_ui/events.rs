//! Events and view models shared between `SettingsView` sub-pages and the
//! Shell wiring (`app/settings_wire.rs`, `app/accounts.rs`, `app/caldav.rs`).

use ferripost_ai::providers::ApiStyle;
use ferripost_core::NetworkConnection;
use zeroize::Zeroizing;

/// All user-initiated actions emitted by `SettingsView` to the Shell.
#[derive(Clone)]
pub enum SettingsAction {
    // General
    CheckUpdatesNow,
    // Accounts
    RenameAccount {
        account_id: i64,
        name: String,
    },
    SetAccountColor {
        account_id: i64,
        color: u32,
    },
    SetAccountSyncDays {
        account_id: i64,
        sync_days: Option<u32>,
    },
    SaveSignature {
        account_id: i64,
        config_json: String,
        plaintext: String,
    },
    PickSignatureImage {
        account_id: i64,
    },
    SetStyleLearn {
        account_id: i64,
        enabled: bool,
    },
    SaveStyleInstructions {
        account_id: i64,
        instructions: String,
    },
    RelearnStyle {
        account_id: i64,
    },
    PreviewStyle {
        account_id: i64,
    },
    ReauthOAuth {
        account_id: i64,
    },
    CancelReauthOAuth,
    UpdateAccountPassword {
        account_id: i64,
        password: Zeroizing<String>,
    },
    // Ferris AI
    SwitchFerrisMode(super::FerrisMode),
    TestFerrisHealth,
    SaveAiProfile {
        id: Option<String>,
        name: String,
        base_url: String,
        api_style: ApiStyle,
        is_local: bool,
        api_key: Option<Zeroizing<String>>,
    },
    DeleteAiProfile {
        id: String,
    },
    ClearAiProfileKey {
        id: String,
    },
    TestAiProfile {
        id: String,
    },
    SetTaskModel {
        task: String,
        profile_id: String,
        model: String,
    },
    // Mail rules
    DraftRule {
        prompt: String,
    },
    SaveRule {
        name: String,
        description: String,
        rule_json: String,
    },
    ToggleRule {
        id: i64,
        enabled: bool,
    },
    DeleteRule {
        id: i64,
    },
    // Calendar & CardDAV & Tasks & Invitations
    SetCalendarVisible {
        calendar_id: i64,
        visible: bool,
    },
    RefreshCalAccount {
        account_id: i64,
    },
    TestCalAccount {
        account_id: i64,
    },
    UpdateCalPassword {
        account_id: i64,
        password: Zeroizing<String>,
    },
    RemoveCalAccount {
        account_id: i64,
    },
    SetCardDavSync {
        account_id: i64,
        enabled: bool,
    },
    SetAddressBookEnabled {
        addressbook_id: i64,
        enabled: bool,
    },
    SetTasksSyncCalendar {
        calendar_id: Option<i64>,
    },
    SetInvitationSender {
        account_id: i64,
        sender: String,
    },
    SaveInvitePrefs {
        guest_updates: String,
        jitsi_server: String,
        rooms_json: String,
    },
    // Privacy: Encryption
    PgpGenerate {
        account_id: i64,
    },
    PgpImportOwn {
        account_id: i64,
        armored: Zeroizing<String>,
        passphrase: Option<Zeroizing<String>>,
    },
    PgpExportBackup {
        fingerprint: String,
    },
    PgpExportPublic {
        fingerprint: String,
    },
    PgpExtend {
        fingerprint: String,
    },
    PgpDeleteOwn {
        fingerprint: String,
    },
    PgpImportPeer {
        armored: String,
    },
    SmimeImportP12 {
        password: Zeroizing<String>,
    },
    SmimeDelete {
        fingerprint: String,
    },
    // Help / Diagnostics
    DiagnosticsSetEnabled {
        enabled: bool,
    },
    DiagnosticsRunBenchmark,
    DiagnosticsExport {
        with_benchmark: bool,
    },
    DiagnosticsClear,
}

#[derive(Clone, Debug)]
pub struct WritingStyleView {
    pub learn_enabled: bool,
    pub sample_count: u64,
    pub updated_at: Option<i64>,
    pub traits: Vec<String>,
    pub instructions: String,
    pub preview_reply: Option<String>,
    pub relearning: bool,
    pub status_note: Option<String>,
}

impl Default for WritingStyleView {
    fn default() -> Self {
        Self {
            learn_enabled: true,
            sample_count: 0,
            updated_at: None,
            traits: Vec::new(),
            instructions: String::new(),
            preview_reply: None,
            relearning: false,
            status_note: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AiProfileView {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_style: ApiStyle,
    pub is_local: bool,
    pub builtin: bool,
    pub managed: bool,
    pub has_key: bool,
    pub test_status: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct TaskModelAssignments {
    pub triage_profile: String,
    pub triage_model: String,
    pub draft_profile: String,
    pub draft_model: String,
    pub decision_profile: String,
    pub decision_model: String,
    pub stt_profile: String,
    pub stt_model: String,
    pub embeddings_ready: bool,
}

#[derive(Clone, Debug)]
pub struct RuleItemView {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub has_ai_condition: bool,
    pub hit_count: i64,
}

#[derive(Clone, Debug)]
pub struct DraftRulePreview {
    pub name: String,
    pub description: String,
    pub rule_json: String,
}

#[derive(Clone, Debug)]
pub struct CalItemView {
    pub id: i64,
    pub display_name: String,
    pub color: Option<String>,
    pub visible: bool,
    pub read_only: bool,
}

#[derive(Clone, Debug)]
pub struct AddressBookView {
    pub id: i64,
    pub display_name: String,
    pub enabled: bool,
    pub contact_count: i64,
}

#[derive(Clone, Debug)]
pub struct CalAccountCardView {
    pub id: i64,
    pub name: String,
    pub username: String,
    pub host: String,
    pub state: String,
    pub last_error: Option<String>,
    pub last_sync: Option<i64>,
    pub pending_ops: usize,
    pub dead_ops: usize,
    pub auto_schedule: bool,
    pub itip_sender: String,
    pub calendars: Vec<CalItemView>,
    pub carddav_enabled: bool,
    pub carddav_error: Option<String>,
    pub carddav_last_sync: Option<i64>,
    pub address_books: Vec<AddressBookView>,
    pub test_status: Option<String>,
}

#[derive(Clone, Debug)]
pub struct VtodoCalendarChoice {
    pub id: i64,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct OwnPgpKeyView {
    pub fingerprint: String,
    pub account_id: Option<i64>,
    pub user_id: String,
    pub backed_up: bool,
    pub expired: bool,
    pub expires_label: Option<String>,
    pub has_pq: bool,
}

#[derive(Clone, Debug)]
pub struct PeerPgpKeyView {
    pub address: String,
    pub fingerprint: String,
    pub source: String,
}

#[derive(Clone, Debug)]
pub struct SmimeCertView {
    pub fingerprint: String,
    pub subject: String,
    pub issuer: String,
    pub valid_until: String,
}

#[derive(Clone, Debug, Default)]
pub struct BenchmarkRowView {
    pub name: String,
    pub elapsed_ms: f64,
    pub full_scan: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DiagnosticsSnapshot {
    pub enabled: bool,
    pub rss_mb: u64,
    pub message_count: u64,
    pub calendar_event_count: u64,
    pub db_size_kb: u64,
    pub sample_count: u64,
    pub benchmark_running: bool,
    pub benchmarks: Vec<BenchmarkRowView>,
    pub status_note: Option<String>,
    pub network: Vec<NetworkConnection>,
}
