//! The 4-step onboarding wizard with real flows: Google and Microsoft
//! open browser OAuth, IMAP takes host + password inline, step 3 asks where
//! the AI runs (or shows the organization's managed profiles when
//! `ORG_CONFIG.hide_openrouter_onboarding` is set), and the style training in
//! step 4 shows honestly whether it is running, paused or failed.
//!
//! Pure step logic lives in [`super::onboarding`]; the step rendering lives
//! in the child modules. The wizard emits events; the host does the work and
//! pushes results back.

use ferripost_core::OrgConfig;
use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, SharedString, Window, actions, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

use crate::composer::ComposerEnv;
use crate::ui_kit::Look;

use super::server_lookup::ServerLookup;

use super::onboarding::{
    AiChoice, AiStepState, CloudKind, EnterAction, EnterContext, ObStep, TrainRowFlags,
    TrainRowState, ai_step_ready, ai_training_runs, enter_action, finish_cta_enabled,
    local_only_default, row_state,
};

mod ai_step;
mod connect_step;
mod endpoint;
mod local_ai;
mod parts;
mod training_step;

pub use connect_step::ImapConnectForm;
pub use endpoint::Endpoint;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedServerOption {
    pub label: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub decision_models: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DictationChoice {
    /// The speech recognition of macOS.
    #[default]
    Apple,
    /// The speech model on this device.
    Local,
    Whisper,
}

actions!(ferripost, [OnboardingEnter]);

/// OAuth providers with their own browser login button.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OAuthProvider {
    Gmail,
    Microsoft,
}

/// The account providers shown in step 2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountProvider {
    Gmail,
    Microsoft,
    Imap,
    Proton,
}

/// Live sync progress of a connected account (step 2 status line).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncProgress {
    Ready,
    Connecting,
    Syncing,
}

/// One connected account as the wizard shows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OnboardingAccount {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub provider: AccountProvider,
    pub sync: SyncProgress,
    pub message_count: u64,
}

/// An AI profile provided by the organization (step 3, org mode).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrgAiProfile {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub is_local: bool,
    pub has_key: bool,
}

/// Which provider form is expanded in step 2.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormKind {
    Gmail,
    Microsoft,
    Imap,
}

/// One style-training row in step 4.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrainRow {
    pub account_id: i64,
    pub account_name: String,
    pub email: String,
    pub pct: u8,
    pub traits: String,
    pub running: bool,
    pub failed: bool,
}

impl TrainRow {
    fn flags(&self) -> TrainRowFlags {
        TrainRowFlags {
            running: self.running,
            failed: self.failed,
            pct: self.pct,
        }
    }
}

/// Which endpoint the host should test (step 3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndpointKind {
    Local,
    Custom,
}

/// Events the wizard emits to its host.
#[derive(Clone, Eq, PartialEq)]
pub enum OnboardingEvent {
    /// Gmail/Microsoft: open the browser OAuth flow.
    ConnectOAuth {
        provider: OAuthProvider,
        account_name: String,
    },
    CancelOAuth,
    /// IMAP: look for the servers of this address.
    FindServers(String),
    /// Something to tell the user in a toast.
    Notice(String),
    /// IMAP: connect with the validated form.
    ConnectImap(ImapConnectForm),
    /// Step 3: detect local OpenAI-compatible servers (Ollama, LM Studio, …).
    DetectLocal,
    /// Step 3: test a local/custom endpoint (key redacted in Debug).
    TestEndpoint {
        kind: EndpointKind,
        url: String,
        key: Zeroizing<String>,
    },
    /// Step 3: store the OpenRouter key.
    SaveOpenRouterKey {
        key: Zeroizing<String>,
    },
    /// Step 3 org mode: store a profile key.
    SaveOrgProfileKey {
        profile_id: String,
        key: Zeroizing<String>,
    },
    /// Step 3: whether only local AI may run. Applies at once, because the
    /// test of a cloud server depends on it.
    LocalOnly(bool),
    /// Step 3: commit the chosen AI setup, then continue to training.
    CommitAi,
    /// Step 4: train one account's writing style.
    TrainRequested {
        account_id: i64,
    },
    /// The wizard is done: mark onboarded and enter the app.
    Finish,
}

impl std::fmt::Debug for OnboardingEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CancelOAuth => f.write_str("CancelOAuth"),
            Self::FindServers(_) => f.write_str("FindServers"),
            Self::Notice(text) => f.debug_tuple("Notice").field(text).finish(),
            Self::DetectLocal => f.write_str("DetectLocal"),
            Self::ConnectOAuth {
                provider,
                account_name,
            } => f
                .debug_struct("ConnectOAuth")
                .field("provider", provider)
                .field("account_name", account_name)
                .finish(),
            Self::ConnectImap(form) => f.debug_tuple("ConnectImap").field(form).finish(),
            Self::TestEndpoint { kind, url, .. } => f
                .debug_struct("TestEndpoint")
                .field("kind", kind)
                .field("url", url)
                .field("key", &"<redacted>")
                .finish(),
            Self::SaveOpenRouterKey { .. } => f.write_str("SaveOpenRouterKey { key: <redacted> }"),
            Self::SaveOrgProfileKey { profile_id, .. } => f
                .debug_struct("SaveOrgProfileKey")
                .field("profile_id", profile_id)
                .field("key", &"<redacted>")
                .finish(),
            Self::LocalOnly(on) => f.debug_tuple("LocalOnly").field(on).finish(),
            Self::CommitAi => f.write_str("CommitAi"),
            Self::TrainRequested { account_id } => f
                .debug_struct("TrainRequested")
                .field("account_id", account_id)
                .finish(),
            Self::Finish => f.write_str("Finish"),
        }
    }
}

impl gpui::EventEmitter<OnboardingEvent> for OnboardingWizard {}

/// Whether the organization config hides the OpenRouter onboarding (org mode).
pub fn org_mode_from_config(config: &OrgConfig) -> bool {
    config.hide_open_router_onboarding == Some(true)
}

/// Which text field has the focus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    AccountName,
    Address,
    Host,
    Port,
    Password,
    OpenRouterKey,
    LocalUrl,
    LocalKey,
    LocalTriage,
    LocalDraft,
    CustomUrl,
    CustomKey,
    CustomTriage,
    CustomDraft,
    WhisperUrl,
    WhisperKey,
    WhisperModel,
    OrgKey,
}

const FIELDS: usize = Field::OrgKey as usize + 1;

/// The local server that is chosen in step 3.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LocalServer {
    Detected(usize),
    /// The user typed an address.
    Manual,
}

pub struct OnboardingWizard {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    fields: [FocusHandle; FIELDS],
    /// The list of choices that is open.
    open_select: Option<SharedString>,
    step: ObStep,
    accounts: Vec<OnboardingAccount>,
    /// `Some` → org mode: the organization's profiles instead of the AI choice.
    org_profiles: Option<Vec<OrgAiProfile>>,
    // Step 2 form state.
    form: Option<FormKind>,
    account_name: String,
    addr: String,
    host: String,
    port: String,
    pass: Zeroizing<String>,
    lookup: ServerLookup,
    /// Looks for the servers when the address is typed.
    address_left: crate::ui_kit::BlurWatch,
    busy: Option<FormKind>,
    /// Why the open form did not connect. Stays until the next try.
    connect_error: Option<String>,
    // Step 3 state.
    ai_choice: AiChoice,
    apple_available: bool,
    cloud_kind: CloudKind,
    local_only: bool,
    openrouter_key: bool,
    key_input: Zeroizing<String>,
    key_error: Option<String>,
    local: Endpoint,
    custom: Endpoint,
    detected_servers: Vec<DetectedServerOption>,
    detecting_local: bool,
    local_server: Option<LocalServer>,
    dict_open: bool,
    /// `None` until the user picks one.
    dict_choice: Option<DictationChoice>,
    whisper_url: String,
    whisper_key: Zeroizing<String>,
    whisper_model: String,
    ai_error: Option<String>,
    /// Org mode: which profile's key field is being edited, and its input.
    org_key_profile: Option<String>,
    org_key_input: Zeroizing<String>,
    committing: bool,
    // Step 4 state.
    train: Vec<TrainRow>,
    paused: bool,
}

impl OnboardingWizard {
    pub fn new(env: ComposerEnv, accounts: Vec<OnboardingAccount>, cx: &mut Context<Self>) -> Self {
        cx.bind_keys([gpui::KeyBinding::new("enter", OnboardingEnter, None)]);
        Self {
            env,
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            fields: std::array::from_fn(|_| cx.focus_handle()),
            open_select: None,
            step: ObStep::Welcome,
            accounts,
            org_profiles: None,
            form: None,
            account_name: String::new(),
            addr: String::new(),
            host: String::new(),
            port: String::new(),
            pass: Zeroizing::default(),
            lookup: ServerLookup::default(),
            address_left: Default::default(),
            busy: None,
            connect_error: None,
            ai_choice: AiChoice::Local,
            apple_available: false,
            cloud_kind: CloudKind::OpenRouter,
            local_only: local_only_default(AiChoice::Local),
            openrouter_key: false,
            key_input: Zeroizing::default(),
            key_error: None,
            local: Endpoint::default(),
            custom: Endpoint::default(),
            detected_servers: Vec::new(),
            detecting_local: false,
            local_server: None,
            dict_open: false,
            dict_choice: None,
            whisper_url: String::new(),
            whisper_key: Zeroizing::default(),
            whisper_model: "whisper-1".to_owned(),
            ai_error: None,
            org_key_profile: None,
            org_key_input: Zeroizing::default(),
            committing: false,
            train: Vec::new(),
            paused: false,
        }
    }

    /// Org mode: the organization's managed AI profiles replace the choice.
    pub fn with_org_profiles(
        env: ComposerEnv,
        accounts: Vec<OnboardingAccount>,
        profiles: Vec<OrgAiProfile>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut wizard = Self::new(env, accounts, cx);
        wizard.org_profiles = Some(profiles);
        wizard
    }

    pub fn env(&self) -> ComposerEnv {
        self.env
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn step(&self) -> ObStep {
        self.step
    }
    pub fn accounts(&self) -> &[OnboardingAccount] {
        &self.accounts
    }
    pub fn org_mode(&self) -> bool {
        self.org_profiles.is_some()
    }
    pub fn org_profiles(&self) -> &[OrgAiProfile] {
        self.org_profiles.as_deref().unwrap_or(&[])
    }
    pub fn set_org_profiles(
        &mut self,
        profiles: Option<Vec<OrgAiProfile>>,
        cx: &mut Context<Self>,
    ) {
        self.org_profiles = profiles;
        cx.notify();
    }
    fn look(&self) -> Look {
        Look::new(self.env.theme, self.env.palette())
    }

    fn field(&self, field: Field) -> &FocusHandle {
        &self.fields[field as usize]
    }

    /// Tells the user something in a toast.
    fn notify_user(&self, key: StringKey, cx: &mut Context<Self>) {
        cx.emit(OnboardingEvent::Notice(self.env.t(key).to_owned()));
    }

    /// How the user wants to dictate: with the recognition of macOS unless
    /// something else is chosen.
    pub fn dictation_choice(&self) -> DictationChoice {
        self.dict_choice.unwrap_or_default()
    }

    /// Address, key and model of the Whisper server.
    pub fn whisper_endpoint(&self) -> (&str, &str, &str) {
        (&self.whisper_url, &self.whisper_key, &self.whisper_model)
    }

    pub fn ai_choice(&self) -> AiChoice {
        self.ai_choice
    }
    /// What is set up in step 3 so far.
    pub fn ai_state(&self) -> AiStepState {
        AiStepState {
            apple_available: self.apple_available,
            local_profile: self.local.verified,
            local_triage_model: self.local.triage.trim().to_owned(),
            local_draft_model: self.local.draft.trim().to_owned(),
            cloud_kind: self.cloud_kind,
            openrouter_key: self.openrouter_key,
            custom_profile: self.custom.verified,
            custom_triage_model: self.custom.triage.trim().to_owned(),
            custom_draft_model: self.custom.draft.trim().to_owned(),
        }
    }
    pub fn local_only(&self) -> bool {
        self.local_only
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn key_error(&self) -> Option<&str> {
        self.key_error.as_deref()
    }
    pub fn committing(&self) -> bool {
        self.committing
    }
    #[cfg(test)]
    pub fn has_connect_error(&self) -> bool {
        self.connect_error.is_some()
    }

    pub fn busy(&self) -> Option<FormKind> {
        self.busy
    }

    /// The host pushes the account list (sync progress included).
    pub fn set_accounts(&mut self, accounts: Vec<OnboardingAccount>, cx: &mut Context<Self>) {
        self.accounts = accounts;
        cx.notify();
    }

    fn any_syncing(&self) -> bool {
        self.accounts
            .iter()
            .any(|a| matches!(a.sync, SyncProgress::Connecting | SyncProgress::Syncing))
    }

    // ----- step navigation -------------------------------------------------

    pub fn go_step(&mut self, step: ObStep, cx: &mut Context<Self>) {
        self.step = step;
        self.open_select = None;
        self.scroll.set_offset(Default::default());
        if step == ObStep::Ai && !self.org_mode() {
            self.set_local_only(self.local_only, cx);
            self.detect_local(cx);
        }
        cx.notify();
    }

    /// Enter drives the steps (spec) — gating lives in `onboarding::enter_action`.
    pub fn enter(&mut self, cx: &mut Context<Self>) {
        let row_states = self.row_states();
        let action = enter_action(
            self.step,
            &EnterContext {
                connected_count: self.accounts.len(),
                ai_ready: self.ai_ready(),
                ai_trains: self.ai_trains(),
                ai_skip: !self.org_mode() && self.ai_choice == AiChoice::Skip,
                row_states: &row_states,
            },
        );
        match action {
            Some(EnterAction::ToConnect) => self.go_step(ObStep::Connect, cx),
            Some(EnterAction::ToastConnectOne) => {
                self.notify_user(StringKey::ToastConnectOne, cx);
            }
            Some(EnterAction::ToKey) => self.go_step(ObStep::Ai, cx),
            Some(EnterAction::ToTraining | EnterAction::ToTrainingPaused) => {
                self.continue_from_ai(cx);
            }
            Some(EnterAction::Finish) => self.finish(cx),
            None => {}
        }
    }

    /// Done: the host marks `ferripost.onboarded` and unmounts the wizard.
    pub fn finish(&mut self, cx: &mut Context<Self>) {
        cx.emit(OnboardingEvent::Finish);
    }

    // ----- step 3: AI setup -------------------------------------------------

    pub fn set_ai_choice(&mut self, choice: AiChoice, cx: &mut Context<Self>) {
        if choice == self.ai_choice {
            return;
        }
        self.ai_choice = choice;
        self.ai_error = None;
        self.set_local_only(local_only_default(choice), cx);
    }

    pub fn set_cloud_kind(&mut self, kind: CloudKind, cx: &mut Context<Self>) {
        self.cloud_kind = kind;
        cx.notify();
    }

    pub fn set_local_only(&mut self, local_only: bool, cx: &mut Context<Self>) {
        self.local_only = local_only;
        cx.emit(OnboardingEvent::LocalOnly(local_only));
        cx.notify();
    }

    pub fn set_apple_available(&mut self, available: bool, cx: &mut Context<Self>) {
        self.apple_available = available;
        cx.notify();
    }

    /// The OpenRouter key exists already.
    pub fn set_openrouter_key_saved(&mut self, saved: bool, cx: &mut Context<Self>) {
        self.openrouter_key = saved;
        cx.notify();
    }

    /// Save the OpenRouter key (Enter in the field or the save button).
    /// Validated like the Intelligence sheet: `sk-or-` prefix and a minimum
    /// length, errors inline (no toast).
    pub fn save_key(&mut self, cx: &mut Context<Self>) {
        let key = self.key_input.trim();
        if !key.starts_with("sk-or-") || key.chars().count() <= 14 {
            self.key_error = Some(self.env.t(StringKey::ToastKeyInvalid).to_owned());
            cx.notify();
            return;
        }
        cx.emit(OnboardingEvent::SaveOpenRouterKey {
            key: self.key_input.clone(),
        });
    }

    /// The host stored the key (or failed).
    pub fn mark_key_saved(&mut self, ok: bool, error: Option<String>, cx: &mut Context<Self>) {
        if ok {
            self.openrouter_key = true;
            self.key_input = Zeroizing::new(String::new());
            self.key_error = None;
        } else {
            self.key_error = error;
        }
        cx.notify();
    }

    /// Org mode: focus a profile's key field (the IME wiring types into it).
    pub fn select_org_key_input(&mut self, profile_id: &str, cx: &mut Context<Self>) {
        self.org_key_profile = Some(profile_id.to_owned());
        self.org_key_input = Zeroizing::new(String::new());
        cx.notify();
    }

    pub fn set_org_key_input(&mut self, key: &str, cx: &mut Context<Self>) {
        self.org_key_input = Zeroizing::new(key.to_owned());
        cx.notify();
    }

    /// Org mode: save the key of the focused profile field.
    pub fn save_org_key_current(&mut self, cx: &mut Context<Self>) {
        let Some(profile_id) = self.org_key_profile.clone() else {
            return;
        };
        let key = self.org_key_input.trim().to_owned();
        if key.is_empty() {
            return;
        }
        cx.emit(OnboardingEvent::SaveOrgProfileKey {
            profile_id,
            key: Zeroizing::new(key),
        });
    }

    pub fn mark_org_key_saved(&mut self, profile_id: &str, ok: bool, cx: &mut Context<Self>) {
        if ok
            && let Some(profiles) = &mut self.org_profiles
            && let Some(profile) = profiles.iter_mut().find(|p| p.id == profile_id)
        {
            profile.has_key = true;
        }
        cx.notify();
    }

    fn org_ready(&self) -> bool {
        self.org_profiles().iter().any(|p| p.is_local || p.has_key)
    }

    /// Step 3 CTA readiness: the org path needs a ready profile, otherwise the
    /// chosen option counts.
    pub fn ai_ready(&self) -> bool {
        if self.org_mode() {
            self.org_ready()
        } else {
            ai_step_ready(self.ai_choice, &self.ai_state())
        }
    }

    pub fn ai_trains(&self) -> bool {
        if self.org_mode() {
            self.org_ready()
        } else {
            ai_training_runs(self.ai_choice, &self.ai_state())
        }
    }

    /// Step 3 CTA: commit the chosen option (not in the org path), then step 4.
    pub fn continue_from_ai(&mut self, cx: &mut Context<Self>) {
        if !self.ai_ready() || self.committing {
            return;
        }
        if self.org_mode() {
            let runs = self.org_ready();
            self.go_training(runs, cx);
            return;
        }
        self.committing = true;
        self.ai_error = None;
        cx.emit(OnboardingEvent::CommitAi);
        cx.notify();
    }

    /// The host committed the AI choice: advance to training on success.
    pub fn mark_ai_committed(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        self.committing = false;
        match result {
            Ok(()) => self.go_training(self.ai_trains(), cx),
            Err(error) => {
                self.ai_error = Some(error);
                cx.notify();
            }
        }
    }

    // ----- step 4: style training -------------------------------------------

    /// Switch to step 4 — with drafting AI the training runs, without it it
    /// pauses honestly.
    fn go_training(&mut self, runs: bool, cx: &mut Context<Self>) {
        self.train = self
            .accounts
            .iter()
            .map(|a| TrainRow {
                account_id: a.id,
                account_name: a.name.clone(),
                email: a.email.clone(),
                pct: 0,
                traits: String::new(),
                running: false,
                failed: false,
            })
            .collect();
        self.paused = !runs;
        self.step = ObStep::Training;
        if runs {
            for row in &self.train {
                cx.emit(OnboardingEvent::TrainRequested {
                    account_id: row.account_id,
                });
            }
        }
        cx.notify();
    }

    /// Org mode skip: continue to paused training without a key.
    pub fn skip_to_paused_training(&mut self, cx: &mut Context<Self>) {
        self.go_training(false, cx);
    }

    pub fn set_train_progress(&mut self, account_id: i64, pct: u8, cx: &mut Context<Self>) {
        if let Some(row) = self.train.iter_mut().find(|r| r.account_id == account_id) {
            row.pct = pct.min(92);
            row.running = true;
            cx.notify();
        }
    }

    pub fn mark_train_done(&mut self, account_id: i64, traits: &str, cx: &mut Context<Self>) {
        if let Some(row) = self.train.iter_mut().find(|r| r.account_id == account_id) {
            row.pct = 100;
            row.running = false;
            row.failed = false;
            row.traits = traits.to_owned();
            cx.notify();
        }
    }

    /// Fail honestly: empty track + FAILED — RETRY instead of a silent 100 %.
    pub fn mark_train_failed(&mut self, account_id: i64, cx: &mut Context<Self>) {
        if let Some(row) = self.train.iter_mut().find(|r| r.account_id == account_id) {
            row.pct = 0;
            row.running = false;
            row.failed = true;
            cx.notify();
        }
    }

    pub fn retry_train(&mut self, account_id: i64, cx: &mut Context<Self>) {
        if let Some(row) = self.train.iter_mut().find(|r| r.account_id == account_id) {
            row.running = true;
            row.failed = false;
            row.pct = 0;
            row.traits.clear();
            cx.emit(OnboardingEvent::TrainRequested { account_id });
            cx.notify();
        }
    }

    pub fn row_states(&self) -> Vec<TrainRowState> {
        self.train
            .iter()
            .map(|row| row_state(&row.flags(), self.paused))
            .collect()
    }

    pub fn finish_enabled(&self) -> bool {
        finish_cta_enabled(&self.row_states())
    }

    /// The paused callout's button: back to the AI step.
    pub fn back_to_ai(&mut self, cx: &mut Context<Self>) {
        self.go_step(ObStep::Ai, cx);
    }
}

const ALL_FIELDS: [Field; FIELDS] = [
    Field::AccountName,
    Field::Address,
    Field::Host,
    Field::Port,
    Field::Password,
    Field::OpenRouterKey,
    Field::LocalUrl,
    Field::LocalKey,
    Field::LocalTriage,
    Field::LocalDraft,
    Field::CustomUrl,
    Field::CustomKey,
    Field::CustomTriage,
    Field::CustomDraft,
    Field::WhisperUrl,
    Field::WhisperKey,
    Field::WhisperModel,
    Field::OrgKey,
];

impl gpui::Render for OnboardingWizard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let address = self.field(Field::Address).clone();
        self.address_left.keep(window, |window| {
            cx.on_blur(&address, window, |this, _, cx| this.look_up(cx))
        });
        let p = self.env.palette();
        let (body, actions) = match self.step {
            ObStep::Welcome => self.render_welcome(cx),
            ObStep::Connect => self.render_connect(cx),
            ObStep::Ai => self.render_ai(cx),
            ObStep::Training => self.render_training(cx),
        };
        div()
            .debug_selector(|| "onboarding".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(24.))
            .bg(rgb(p.app))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &OnboardingEnter, window, cx| {
                let field = ALL_FIELDS
                    .into_iter()
                    .find(|field| this.field(*field).is_focused(window));
                match field {
                    Some(field) => this.enter_in_field(field, cx),
                    None => this.enter(cx),
                }
            }))
            .child(
                self.look()
                    .overlay()
                    .debug_selector(|| "onboarding-card".into())
                    .w(px(620.))
                    .max_h_full()
                    .flex_initial()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .bg(rgb(p.content))
                    // A step that is taller than the window scrolls behind the
                    // buttons, so the way on is always in sight.
                    .child(
                        div()
                            .id("onboarding-scroll")
                            .debug_selector(|| "onboarding-scroll".into())
                            .flex()
                            .flex_col()
                            .flex_initial()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(px(44.))
                            .pt(px(40.))
                            .child(body),
                    )
                    .child(
                        actions
                            .debug_selector(|| "ob-actions".into())
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(16.))
                            .px(px(44.))
                            .pb(px(40.)),
                    ),
            )
    }
}
