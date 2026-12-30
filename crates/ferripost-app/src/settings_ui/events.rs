//! Events and view models shared between `SettingsView` sub-pages and the
//! Shell wiring (`app/settings_wire.rs`, `app/accounts.rs`, `app/caldav.rs`).

use chrono::NaiveDate;
use ferripost_ai::providers::ApiStyle;
use ferripost_ai::providers::registry::is_loopback_url;
use ferripost_core::i18n::StringKey;
use ferripost_core::{BudgetReport, LoadSample, SlowEvent, TimingSummary};
use ferripost_dav::calendar::repo::CalProvider;
use ferripost_db::repos::MailTemplate;
use zeroize::Zeroizing;

/// All user-initiated actions emitted by `SettingsView` to the Shell.
#[derive(Clone)]
pub enum SettingsAction {
    BecomeDefaultMailApp,
    CheckUpdatesNow,
    ResetPaneWidths,
    ShowHelp,
    ReportProblem,
    Account(AccountAction),
    Style(StyleAction),
    Ai(AiAction),
    Rule(RuleAction),
    Template(TemplateAction),
    Calendar(CalendarAction),
    Keys(KeyAction),
    Diagnostics(DiagnosticsAction),
}

/// Changes to a mail account.
#[derive(Clone)]
pub enum AccountAction {
    Sync {
        account_id: i64,
    },
    Rename {
        account_id: i64,
        name: String,
    },
    SetColor {
        account_id: i64,
        color: u32,
    },
    SetSyncDays {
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
    DropSignatureImage {
        account_id: i64,
        path: std::path::PathBuf,
    },
    /// Takes an own signature from the clipboard.
    PasteSignature {
        account_id: i64,
    },
    PickSignatureFile {
        account_id: i64,
    },
    DropSignatureFile {
        account_id: i64,
        path: std::path::PathBuf,
    },
    Reauth {
        account_id: i64,
    },
    CancelReauth,
    UpdatePassword {
        account_id: i64,
        password: Zeroizing<String>,
    },
    /// The name beside an address. Without `sender_id` it is the address of
    /// the account itself.
    NameSender {
        account_id: i64,
        sender_id: Option<i64>,
        name: String,
    },
    AddSender {
        account_id: i64,
        email: String,
        name: String,
    },
    RemoveSender {
        sender_id: i64,
    },
    /// Looks for mailboxes that others share with the account.
    FindShared {
        account_id: i64,
    },
    AddShared {
        account_id: i64,
        mailbox: super::MailboxChoice,
    },
    Away {
        account_id: i64,
        request: AwayRequest,
    },
}

/// What the mail server shall do with the out-of-office reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AwayRequest {
    Read,
    TurnOn(ferripost_mail::away::AwayReply),
    TurnOff,
}

/// How Ferris learns to write like the user.
#[derive(Clone)]
pub enum StyleAction {
    SetLearn {
        account_id: i64,
        enabled: bool,
    },
    SaveInstructions {
        account_id: i64,
        instructions: String,
    },
    Relearn {
        account_id: i64,
    },
    Preview {
        account_id: i64,
    },
}

/// The models and their providers.
#[derive(Clone)]
pub enum AiAction {
    SwitchMode(super::FerrisMode),
    TestHealth,
    SaveProfile {
        id: Option<String>,
        name: String,
        base_url: String,
        api_style: ApiStyle,
        is_local: bool,
        api_key: Option<Zeroizing<String>>,
        /// Asks the server for its models once it is saved.
        test: bool,
    },
    SaveOpenRouterKey(Zeroizing<String>),
    DeleteProfile {
        id: String,
    },
    ClearProfileKey {
        id: String,
    },
    /// Sorts a made-up mail with a model. `slot` is where the result shows.
    TestModel {
        slot: &'static str,
        profile_id: String,
        model: String,
    },
    /// Asks a decision model two questions about a made-up mail.
    TestDecision {
        profile_id: String,
        model: String,
    },
    /// Asks a provider which models it has.
    LoadModels {
        profile_id: String,
    },
    SetTaskModel {
        task: String,
        profile_id: String,
        model: String,
    },
    DownloadSearchModel,
    /// The model that writes down dictations on this device.
    DownloadSpeechModel,
}

/// Mail rules.
#[derive(Clone)]
pub enum RuleAction {
    Draft {
        prompt: String,
    },
    Save {
        name: String,
        description: String,
        rule_json: String,
    },
    Toggle {
        id: i64,
        enabled: bool,
    },
    Delete {
        id: i64,
    },
}

/// Text templates.
#[derive(Clone)]
pub enum TemplateAction {
    /// A new one for id 0.
    Save(MailTemplate),
    Delete(i64),
}

/// The name of a service with its own sign-in, `None` for CalDAV.
pub(crate) fn provider_name(provider: CalProvider) -> Option<&'static str> {
    match provider {
        CalProvider::CalDav => None,
        CalProvider::Google => Some("Google"),
        CalProvider::Microsoft => Some("Microsoft"),
    }
}

/// Calendar accounts and what they bring: contacts, tasks, invitations.
#[derive(Clone)]
pub enum CalendarAction {
    SetVisible {
        calendar_id: i64,
        visible: bool,
    },
    Refresh {
        account_id: i64,
    },
    Test {
        account_id: i64,
    },
    UpdatePassword {
        account_id: i64,
        password: Zeroizing<String>,
    },
    /// For accounts that sign in through the browser.
    SignInAgain {
        account_id: i64,
    },
    Remove {
        account_id: i64,
    },
    SetContactsSync {
        account_id: i64,
        enabled: bool,
    },
    SetAddressBookEnabled {
        addressbook_id: i64,
        enabled: bool,
    },
    SetTasksCalendar {
        calendar_id: Option<i64>,
    },
    SetInvitationSender {
        account_id: i64,
        sender: String,
    },
    SaveInvitePrefs {
        guest_updates: String,
        /// Only what is valid is saved.
        jitsi_server: Option<String>,
        rooms_json: Option<String>,
    },
}

/// What the user does with keys and certificates. The strings are fingerprints.
#[derive(Clone)]
pub enum KeyAction {
    Generate {
        account: i64,
    },
    ImportOwn {
        account: i64,
        armored: Zeroizing<String>,
        password: Zeroizing<String>,
    },
    ImportContact {
        armored: Zeroizing<String>,
    },
    SaveBackup(String),
    SavePublic(String),
    Extend(String),
    AddPostQuantum(String),
    Delete(String),
    ImportCertificate {
        data: Zeroizing<Vec<u8>>,
        password: Zeroizing<String>,
    },
    DeleteCertificate(String),
}

impl std::fmt::Debug for KeyAction {
    /// Keys and passwords stay out of logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyAction")
    }
}

#[derive(Clone, Debug)]
pub struct WritingStyleView {
    pub learn_enabled: bool,
    /// How many replies it was learned from and when.
    pub learned: Option<(u64, i64)>,
    pub traits: Vec<String>,
    /// How the user usually ends a mail.
    pub closing: Option<String>,
    pub instructions: String,
    pub preview_reply: Option<String>,
    pub previewing: bool,
    pub relearning: bool,
    /// Why learning or the sample did not work.
    pub failure: Option<String>,
}

impl Default for WritingStyleView {
    fn default() -> Self {
        Self {
            learn_enabled: true,
            learned: None,
            traits: Vec::new(),
            closing: None,
            instructions: String::new(),
            preview_reply: None,
            previewing: false,
            relearning: false,
            failure: None,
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
}

impl AiProfileView {
    /// "Local only" allows just the servers on this Mac.
    pub fn on_device(&self) -> bool {
        self.is_local && is_loopback_url(&self.base_url)
    }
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
}

/// The model for the search by meaning and how far its index is.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SearchModelView {
    pub state: ModelState,
    pub eligible: i64,
    pub indexed: i64,
    /// Mails whose files are still to be read.
    pub files_waiting: i64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ModelState {
    #[default]
    Missing,
    Downloading,
    DownloadFailed,
    Ready,
    /// The files are there, but the model does not start.
    Broken,
}

impl TaskModelAssignments {
    /// The provider and the model of a task.
    pub fn of(&self, task: &str) -> (&String, &String) {
        match task {
            "draft" => (&self.draft_profile, &self.draft_model),
            "decision" => (&self.decision_profile, &self.decision_model),
            "stt" => (&self.stt_profile, &self.stt_model),
            _ => (&self.triage_profile, &self.triage_model),
        }
    }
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
    pub provider: CalProvider,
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
    /// A connection test runs.
    pub busy: bool,
    /// Why the last test or change did not work.
    pub problem: Option<String>,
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
    pub backed_up: bool,
    pub expires: Option<NaiveDate>,
    pub expired: bool,
    pub has_pq: bool,
    pub imported: bool,
}

#[derive(Clone, Debug)]
pub struct PeerPgpKeyView {
    pub address: String,
    pub fingerprint: String,
    pub source: StringKey,
}

#[derive(Clone, Debug)]
pub struct SmimeCertView {
    pub fingerprint: String,
    /// Its addresses, or its subject if it has none.
    pub name: String,
    pub issuer: String,
    pub valid_until: NaiveDate,
}

/// The panel with the measurements, for experts.
#[derive(Clone, Debug, Default)]
pub struct PerformanceView {
    pub measuring: bool,
    pub latest: Option<LoadSample>,
    pub samples: usize,
    pub earlier_sessions: usize,
    pub budgets: BudgetReport,
    /// Those that took most of the time.
    pub operations: Vec<TimingSummary>,
    pub slow: Vec<SlowEvent>,
}

/// What runs right now, because the user asked for it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DiagnosticsJob {
    #[default]
    None,
    Benchmark,
    Export,
}

#[derive(Clone, Copy, Debug)]
pub enum DiagnosticsAction {
    Measure(bool),
    RunBenchmark,
    Export { with_benchmark: bool },
    Clear,
}
