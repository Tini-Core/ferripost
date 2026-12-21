//! The 4-step onboarding wizard with real flows: Google and Microsoft
//! open browser OAuth, IMAP takes host + password inline, step 3 asks where
//! the AI runs (or shows the organization's managed profiles when
//! `ORG_CONFIG.hide_openrouter_onboarding` is set), and the style training in
//! step 4 shows honestly whether it is running, paused or failed.
//!
//! Pure step logic lives in [`super::onboarding`]; the step rendering lives
//! in the [`connect_step`]/[`ai_step`]/[`training_step`] child modules. The
//! wizard emits events; the host performs the IPC and pushes results back.

use std::cell::Cell;

use ferripost_core::OrgConfig;
use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, Window, actions, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

use crate::composer::ComposerEnv;

use super::onboarding::{
    AiChoice, AiStepState, CloudKind, EnterAction, EnterContext, ObStep, TrainRowFlags,
    TrainRowState, ai_step_ready, ai_training_runs, enter_action, finish_cta_enabled,
    local_only_default, row_state,
};

mod ai_extras;
mod ai_step;
mod connect_step;
mod training_step;

pub use connect_step::ImapConnectForm;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedServerOption {
    pub label: String,
    pub base_url: String,
    pub models: Vec<String>,
    pub decision_models: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DictationChoice {
    Apple,
    Whisper,
    None,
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
    /// Step 3: commit the chosen AI setup, then continue to training.
    CommitAi {
        choice: AiChoice,
        local_only: bool,
    },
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
            Self::CommitAi { choice, local_only } => f
                .debug_struct("CommitAi")
                .field("choice", choice)
                .field("local_only", local_only)
                .finish(),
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

pub struct OnboardingWizard {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    inputs: [FocusHandle; 11],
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
    busy: Option<FormKind>,
    form_error: Option<String>,
    notice: Option<String>,
    // Step 3 state.
    ai_choice: AiChoice,
    ai_state: AiStepState,
    local_only: bool,
    key_input: Zeroizing<String>,
    key_error: Option<String>,
    local_url: String,
    local_key: Zeroizing<String>,
    local_models: Vec<String>,
    local_decision_models: Vec<String>,
    local_decision_model: String,
    detected_servers: Vec<DetectedServerOption>,
    detecting_local: bool,
    custom_url: String,
    custom_key: Zeroizing<String>,
    custom_models: Vec<String>,
    custom_api_style: ferripost_ai::providers::ApiStyle,
    dict_open: bool,
    dict_choice: DictationChoice,
    whisper_url: String,
    whisper_model: String,
    endpoint_error: Option<String>,
    pub(crate) endpoint_revision: u64,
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
            inputs: std::array::from_fn(|_| cx.focus_handle()),
            step: ObStep::Welcome,
            accounts,
            org_profiles: None,
            form: None,
            account_name: String::new(),
            addr: String::new(),
            host: String::new(),
            port: String::new(),
            pass: Zeroizing::new(String::new()),
            busy: None,
            form_error: None,
            notice: None,
            ai_choice: AiChoice::Local,
            ai_state: AiStepState::default(),
            local_only: local_only_default(AiChoice::Local),
            key_input: Zeroizing::new(String::new()),
            key_error: None,
            local_url: "http://127.0.0.1:11434/v1".to_owned(),
            local_key: Zeroizing::new(String::new()),
            local_models: Vec::new(),
            local_decision_models: Vec::new(),
            local_decision_model: String::new(),
            detected_servers: Vec::new(),
            detecting_local: false,
            custom_url: String::new(),
            custom_key: Zeroizing::new(String::new()),
            custom_models: Vec::new(),
            custom_api_style: ferripost_ai::providers::ApiStyle::Chat,
            dict_open: false,
            dict_choice: DictationChoice::None,
            whisper_url: "http://127.0.0.1:8000/v1".to_owned(),
            whisper_model: "whisper-1".to_owned(),
            endpoint_error: None,
            endpoint_revision: 0,
            ai_error: None,
            org_key_profile: None,
            org_key_input: Zeroizing::new(String::new()),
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
    pub fn custom_api_style(&self) -> ferripost_ai::providers::ApiStyle {
        self.custom_api_style
    }
    pub fn toggle_custom_api_style(&mut self, cx: &mut Context<Self>) {
        self.custom_api_style = match self.custom_api_style {
            ferripost_ai::providers::ApiStyle::Chat => ferripost_ai::providers::ApiStyle::Responses,
            ferripost_ai::providers::ApiStyle::Responses => ferripost_ai::providers::ApiStyle::Chat,
        };
        cx.notify();
    }
    pub fn local_decision_model(&self) -> &str {
        &self.local_decision_model
    }
    pub fn dictation_choice(&self) -> DictationChoice {
        self.dict_choice
    }
    pub fn whisper_endpoint(&self) -> (&str, &str) {
        (&self.whisper_url, &self.whisper_model)
    }
    pub fn trigger_detect_local(&mut self, cx: &mut Context<Self>) {
        self.detecting_local = true;
        cx.emit(OnboardingEvent::DetectLocal);
        cx.notify();
    }
    pub fn set_detected_local_servers(
        &mut self,
        servers: Vec<DetectedServerOption>,
        cx: &mut Context<Self>,
    ) {
        self.detecting_local = false;
        self.detected_servers = servers;
        if !self.detected_servers.is_empty() && !self.ai_state.local_profile {
            self.select_detected_server(0, cx);
        } else {
            cx.notify();
        }
    }
    pub fn select_detected_server(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(srv) = self.detected_servers.get(idx).cloned() else {
            return;
        };
        self.local_url = srv.base_url;
        self.set_local_models(srv.models, srv.decision_models, cx);
    }
    pub fn set_local_models(
        &mut self,
        models: Vec<String>,
        decision_models: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.local_models = models.clone();
        self.local_decision_models = decision_models.clone();
        self.local_decision_model = decision_models
            .iter()
            .find(|m| m.to_ascii_lowercase().contains("clef-flash"))
            .or_else(|| decision_models.first())
            .cloned()
            .unwrap_or_default();
        if let Some(picked) = ferripost_ai::providers::local_detect::pick_local_models(&models) {
            self.ai_state.local_profile = true;
            self.ai_state.local_triage_model = picked.triage;
            self.ai_state.local_draft_model = picked.draft;
            self.endpoint_error = None;
        } else if let Some(first) = models.first() {
            self.ai_state.local_profile = true;
            self.ai_state.local_triage_model = first.clone();
            self.ai_state.local_draft_model = first.clone();
            self.endpoint_error = None;
        }
        cx.notify();
    }
    pub fn set_custom_models(&mut self, models: Vec<String>, cx: &mut Context<Self>) {
        self.custom_models = models.clone();
        if let Some(first) = models.first() {
            self.ai_state.custom_profile = true;
            self.ai_state.custom_triage_model = first.clone();
            self.ai_state.custom_draft_model = first.clone();
            self.endpoint_error = None;
        }
        cx.notify();
    }
    pub(super) fn cycle_model(&mut self, kind: EndpointKind, triage: bool, cx: &mut Context<Self>) {
        let list = match kind {
            EndpointKind::Local => &self.local_models,
            EndpointKind::Custom => &self.custom_models,
        };
        if list.is_empty() {
            return;
        }
        let target = match (kind, triage) {
            (EndpointKind::Local, true) => &mut self.ai_state.local_triage_model,
            (EndpointKind::Local, false) => &mut self.ai_state.local_draft_model,
            (EndpointKind::Custom, true) => &mut self.ai_state.custom_triage_model,
            (EndpointKind::Custom, false) => &mut self.ai_state.custom_draft_model,
        };
        let pos = list.iter().position(|m| m == target).unwrap_or(0);
        *target = list[(pos + 1) % list.len()].clone();
        cx.notify();
    }
    pub(super) fn cycle_decision_model(&mut self, cx: &mut Context<Self>) {
        if self.local_decision_models.is_empty() {
            return;
        }
        if self.local_decision_model.is_empty() {
            self.local_decision_model = self.local_decision_models[0].clone();
        } else {
            let pos = self
                .local_decision_models
                .iter()
                .position(|m| m == &self.local_decision_model)
                .unwrap_or(0);
            if pos + 1 >= self.local_decision_models.len() {
                self.local_decision_model.clear();
            } else {
                self.local_decision_model = self.local_decision_models[pos + 1].clone();
            }
        }
        cx.notify();
    }
    pub fn ai_choice(&self) -> AiChoice {
        self.ai_choice
    }
    pub fn ai_state(&self) -> &AiStepState {
        &self.ai_state
    }
    pub fn local_only(&self) -> bool {
        self.local_only
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn train_rows(&self) -> &[TrainRow] {
        &self.train
    }
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
    pub fn form_error(&self) -> Option<&str> {
        self.form_error.as_deref()
    }
    pub fn key_error(&self) -> Option<&str> {
        self.key_error.as_deref()
    }
    pub fn committing(&self) -> bool {
        self.committing
    }
    pub fn busy(&self) -> Option<FormKind> {
        self.busy
    }

    /// The host pushes the account list (sync progress included).
    pub fn set_accounts(&mut self, accounts: Vec<OnboardingAccount>, cx: &mut Context<Self>) {
        self.accounts = accounts;
        cx.notify();
    }

    pub fn update_account(
        &mut self,
        id: i64,
        sync: SyncProgress,
        message_count: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(account) = self.accounts.iter_mut().find(|a| a.id == id) {
            account.sync = sync;
            account.message_count = message_count;
            cx.notify();
        }
    }

    fn any_syncing(&self) -> bool {
        self.accounts
            .iter()
            .any(|a| matches!(a.sync, SyncProgress::Connecting | SyncProgress::Syncing))
    }

    fn provider_connected(&self, kind: FormKind) -> bool {
        self.accounts.iter().any(|a| match kind {
            FormKind::Gmail => a.provider == AccountProvider::Gmail,
            FormKind::Microsoft => a.provider == AccountProvider::Microsoft,
            FormKind::Imap => matches!(a.provider, AccountProvider::Imap | AccountProvider::Proton),
        })
    }

    // ----- step navigation -------------------------------------------------

    pub fn go_step(&mut self, step: ObStep, cx: &mut Context<Self>) {
        self.step = step;
        self.notice = None;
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
                self.notice = Some(self.env.t(StringKey::ToastConnectOne).to_owned());
                cx.notify();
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
        self.endpoint_revision += 1;
        self.ai_choice = choice;
        self.local_only = local_only_default(choice);
        self.key_error = None;
        cx.notify();
    }

    pub fn set_cloud_kind(&mut self, kind: CloudKind, cx: &mut Context<Self>) {
        self.ai_state.cloud_kind = kind;
        cx.notify();
    }

    pub fn set_local_only(&mut self, local_only: bool, cx: &mut Context<Self>) {
        self.local_only = local_only;
        cx.notify();
    }

    pub fn set_apple_available(&mut self, available: bool, cx: &mut Context<Self>) {
        self.ai_state.apple_available = available;
        cx.notify();
    }

    /// The host verified a local endpoint: profile set with both models.
    pub fn set_local_profile(&mut self, triage: &str, draft: &str, cx: &mut Context<Self>) {
        self.ai_state.local_profile = true;
        self.ai_state.local_triage_model = triage.to_owned();
        self.ai_state.local_draft_model = draft.to_owned();
        cx.notify();
    }

    pub fn set_custom_profile(&mut self, triage: &str, draft: &str, cx: &mut Context<Self>) {
        self.ai_state.custom_profile = true;
        self.ai_state.custom_triage_model = triage.to_owned();
        self.ai_state.custom_draft_model = draft.to_owned();
        cx.notify();
    }

    pub fn set_key_input(&mut self, key: &str, cx: &mut Context<Self>) {
        self.key_input = Zeroizing::new(key.to_owned());
        self.key_error = None;
        cx.notify();
    }

    fn reset_endpoint(&mut self, kind: EndpointKind) {
        self.endpoint_revision += 1;
        self.endpoint_error = None;
        match kind {
            EndpointKind::Local => self.ai_state.local_profile = false,
            EndpointKind::Custom => self.ai_state.custom_profile = false,
        }
    }

    pub(crate) fn selected_endpoint(&self) -> Option<(&str, &str, &str)> {
        match self.ai_choice {
            AiChoice::Local if self.ai_state.local_profile => Some((
                self.local_url.trim(),
                &self.local_key,
                &self.ai_state.local_draft_model,
            )),
            AiChoice::Cloud
                if self.ai_state.cloud_kind == CloudKind::Custom
                    && self.ai_state.custom_profile =>
            {
                Some((
                    self.custom_url.trim(),
                    &self.custom_key,
                    &self.ai_state.custom_draft_model,
                ))
            }
            _ => None,
        }
    }

    pub fn set_local_url(&mut self, url: &str, cx: &mut Context<Self>) {
        self.reset_endpoint(EndpointKind::Local);
        self.local_url = url.to_owned();
        self.endpoint_error = None;
        cx.notify();
    }
    pub fn set_local_key(&mut self, key: &str, cx: &mut Context<Self>) {
        self.reset_endpoint(EndpointKind::Local);
        self.local_key = Zeroizing::new(key.to_owned());
        cx.notify();
    }
    pub fn set_custom_url(&mut self, url: &str, cx: &mut Context<Self>) {
        self.reset_endpoint(EndpointKind::Custom);
        self.custom_url = url.to_owned();
        self.endpoint_error = None;
        cx.notify();
    }
    pub fn set_custom_key(&mut self, key: &str, cx: &mut Context<Self>) {
        self.reset_endpoint(EndpointKind::Custom);
        self.custom_key = Zeroizing::new(key.to_owned());
        cx.notify();
    }

    /// Test the local/custom endpoint (the host verifies and then pushes
    /// `set_local_profile`/`set_custom_profile` or `set_endpoint_error`).
    pub fn test_endpoint(&mut self, kind: EndpointKind, cx: &mut Context<Self>) {
        self.reset_endpoint(kind);
        cx.notify();
        let (url, key) = match kind {
            EndpointKind::Local => (&self.local_url, &self.local_key),
            EndpointKind::Custom => (&self.custom_url, &self.custom_key),
        };
        if url.trim().is_empty() {
            return;
        }
        cx.emit(OnboardingEvent::TestEndpoint {
            kind,
            url: url.trim().to_owned(),
            key: key.clone(),
        });
    }

    pub fn set_endpoint_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.endpoint_error = Some(message.to_owned());
        cx.notify();
    }

    /// Save the OpenRouter key (Enter in the field or the save button).
    /// Validated like the Intelligence sheet: `sk-or-` prefix and a minimum
    /// length, errors inline (no toast).
    pub fn save_key(&mut self, cx: &mut Context<Self>) {
        let key = self.key_input.trim();
        if key.is_empty() {
            return;
        }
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
            self.ai_state.openrouter_key = true;
            self.key_input = Zeroizing::new(String::new());
            self.key_error = None;
        } else {
            self.key_error = error;
        }
        cx.notify();
    }

    /// Org mode: save a profile key.
    pub fn save_org_key(&mut self, profile_id: &str, key: &str, cx: &mut Context<Self>) {
        if key.trim().is_empty() {
            return;
        }
        cx.emit(OnboardingEvent::SaveOrgProfileKey {
            profile_id: profile_id.to_owned(),
            key: Zeroizing::new(key.to_owned()),
        });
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
            ai_step_ready(self.ai_choice, &self.ai_state)
        }
    }

    pub fn ai_trains(&self) -> bool {
        if self.org_mode() {
            self.org_ready()
        } else {
            ai_training_runs(self.ai_choice, &self.ai_state)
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
        cx.emit(OnboardingEvent::CommitAi {
            choice: self.ai_choice,
            local_only: self.local_only,
        });
        cx.notify();
    }

    /// The host committed the AI choice: advance to training on success.
    pub fn mark_ai_committed(&mut self, ok: bool, error: Option<String>, cx: &mut Context<Self>) {
        self.committing = false;
        if ok {
            let runs = self.ai_trains();
            self.go_training(runs, cx);
        } else {
            self.ai_error = error;
            cx.notify();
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

impl gpui::Render for OnboardingWizard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let ids = Cell::new(0u64);
        let step = self.step;
        let card = match step {
            ObStep::Welcome => connect_step::render_welcome(self, cx, &ids),
            ObStep::Connect => connect_step::render_connect(self, cx, &ids),
            ObStep::Ai => ai_step::render(self, cx, &ids),
            ObStep::Training => training_step::render(self, cx, &ids),
        };
        div()
            .debug_selector(|| "onboarding".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.app))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &OnboardingEnter, window, cx| {
                // Enter drives the steps only OUTSIDE the text inputs: while
                // a step-2/3 field holds focus, Enter belongs to the field
                // (save key, submit form) and must not advance the wizard.
                if this.inputs.iter().any(|input| input.is_focused(window)) {
                    return;
                }
                this.enter(cx);
            }))
            .child(
                div()
                    .id("onboarding-scroll")
                    .debug_selector(|| "onboarding-scroll".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .h_full()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .w_full()
                            .py_8()
                            .px_5()
                            .child(
                                div()
                                    .debug_selector(|| "onboarding-card".into())
                                    .w(px(620.))
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .rounded(px(crate::chrome::control_radius(self.env.theme)))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .bg(rgb(p.content))
                                    .p_5()
                                    .child(card),
                            ),
                    ),
            )
    }
}
