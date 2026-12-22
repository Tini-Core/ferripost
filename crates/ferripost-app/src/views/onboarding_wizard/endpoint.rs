//! A server for the AI in step 3: its address, its key and its models.

use ferripost_ai::providers::ApiStyle;
use ferripost_ai::providers::local_detect::pick_local_models;
use ferripost_core::i18n::StringKey;
use gpui::Context;
use zeroize::Zeroizing;

use super::{
    AiChoice, CloudKind, DetectedServerOption, EndpointKind, LocalServer, OnboardingEvent,
    OnboardingWizard,
};

/// A server that speaks the OpenAI protocol.
pub struct Endpoint {
    pub url: String,
    pub key: Zeroizing<String>,
    pub style: ApiStyle,
    /// The server answered with its models.
    pub verified: bool,
    pub models: Vec<String>,
    /// The model that sorts the mail.
    pub triage: String,
    /// The model that writes.
    pub draft: String,
    pub decision_models: Vec<String>,
    /// Empty if no decision model shall be used.
    pub decision: String,
    pub(super) testing: bool,
    pub(super) error: Option<String>,
    /// The product, if the server was found on this machine.
    pub label: Option<String>,
    /// Counts the changes, so a late answer about old values is ignored.
    revision: u64,
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            url: String::new(),
            key: Zeroizing::default(),
            style: ApiStyle::Chat,
            verified: false,
            models: Vec::new(),
            triage: String::new(),
            draft: String::new(),
            decision_models: Vec::new(),
            decision: String::new(),
            testing: false,
            error: None,
            label: None,
            revision: 0,
        }
    }
}

impl Endpoint {
    /// What was found out about the server does not count for new values.
    pub(super) fn changed(&mut self) {
        self.revision += 1;
        self.verified = false;
        self.testing = false;
        self.error = None;
        self.label = None;
        self.models.clear();
        self.decision_models.clear();
        self.decision.clear();
    }

    fn found(&mut self, models: Vec<String>, decision_models: Vec<String>, choose: bool) {
        let picked = choose.then(|| pick_local_models(&models)).flatten();
        let (triage, draft) = picked.map_or_else(Default::default, |m| (m.triage, m.draft));
        self.triage = triage;
        self.draft = draft;
        self.decision = if choose {
            decision_models
                .iter()
                .find(|model| model.starts_with("clef-flash"))
                .or(decision_models.first())
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        };
        self.models = models;
        self.decision_models = decision_models;
        self.verified = true;
        self.testing = false;
        self.error = None;
    }
}

impl OnboardingWizard {
    pub fn endpoint(&self, kind: EndpointKind) -> &Endpoint {
        match kind {
            EndpointKind::Local => &self.local,
            EndpointKind::Custom => &self.custom,
        }
    }

    pub(super) fn endpoint_mut(&mut self, kind: EndpointKind) -> &mut Endpoint {
        match kind {
            EndpointKind::Local => &mut self.local,
            EndpointKind::Custom => &mut self.custom,
        }
    }

    /// The server that the chosen option uses.
    pub(crate) fn selected_endpoint(&self) -> Option<&Endpoint> {
        let endpoint = match (self.ai_choice, self.cloud_kind) {
            (AiChoice::Local, _) => &self.local,
            (AiChoice::Cloud, CloudKind::Custom) => &self.custom,
            _ => return None,
        };
        endpoint.verified.then_some(endpoint)
    }

    /// Looks for local servers, at the start of step 3 and on demand.
    pub fn detect_local(&mut self, cx: &mut Context<Self>) {
        if self.detecting_local {
            return;
        }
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
        let untouched = self.local_server.is_none() && self.local.url.is_empty();
        if let Some(LocalServer::Detected(i)) = self.local_server {
            // The list may have changed, the choice stays with its address.
            let at = servers.iter().position(|s| s.base_url == self.local.url);
            let same = servers.get(i).is_some_and(|s| s.base_url == self.local.url);
            if !same {
                self.local_server = Some(at.map_or(LocalServer::Manual, LocalServer::Detected));
            }
        }
        self.detected_servers = servers;
        if untouched {
            self.select_detected_server(0, cx);
        }
        cx.notify();
    }

    pub fn select_detected_server(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(server) = self.detected_servers.get(i).cloned() else {
            return;
        };
        self.local_server = Some(LocalServer::Detected(i));
        self.local.changed();
        self.local.url = server.base_url;
        self.local.key = Zeroizing::default();
        self.local
            .found(server.models, server.decision_models, true);
        self.local.label = Some(server.label);
        cx.notify();
    }

    /// The user wants to type the address of a local server.
    pub(super) fn use_other_address(&mut self, cx: &mut Context<Self>) {
        self.local_server = Some(LocalServer::Manual);
        self.local.changed();
        self.local.url.clear();
        cx.notify();
    }

    /// The user changed the address of a server.
    pub fn type_url(&mut self, kind: EndpointKind, url: &str) {
        if kind == EndpointKind::Local {
            self.local_server = Some(LocalServer::Manual);
        }
        let endpoint = self.endpoint_mut(kind);
        endpoint.changed();
        endpoint.url = url.to_owned();
    }

    /// The user typed the names of the models.
    pub fn type_models(&mut self, kind: EndpointKind, triage: &str, draft: &str) {
        let endpoint = self.endpoint_mut(kind);
        endpoint.triage = triage.to_owned();
        endpoint.draft = draft.to_owned();
    }

    /// Asks the server for its models. The host answers with
    /// [`Self::set_models`] or [`Self::set_endpoint_error`].
    pub fn test_endpoint(&mut self, kind: EndpointKind, cx: &mut Context<Self>) {
        let endpoint = self.endpoint_mut(kind);
        let url = endpoint.url.trim().to_owned();
        if url.is_empty() || endpoint.testing {
            return;
        }
        endpoint.testing = true;
        endpoint.error = None;
        let key = endpoint.key.clone();
        cx.emit(OnboardingEvent::TestEndpoint { kind, url, key });
        cx.notify();
    }

    pub(crate) fn endpoint_revision(&self, kind: EndpointKind) -> u64 {
        self.endpoint(kind).revision
    }

    /// The server answered. For a local one the wizard picks the models.
    pub fn set_models(
        &mut self,
        kind: EndpointKind,
        models: Vec<String>,
        decision_models: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let choose = kind == EndpointKind::Local;
        self.endpoint_mut(kind)
            .found(models, decision_models, choose);
        cx.notify();
    }

    pub fn set_endpoint_error(&mut self, kind: EndpointKind, text: &str, cx: &mut Context<Self>) {
        let endpoint = self.endpoint_mut(kind);
        endpoint.testing = false;
        endpoint.verified = false;
        endpoint.error = Some(text.to_owned());
        cx.notify();
    }

    /// "3 models" beside a server.
    pub(super) fn model_count(&self, n: usize) -> String {
        if n == 1 {
            return self.env.t(StringKey::ObAiModelOne).to_owned();
        }
        let n = n.to_string();
        ferripost_core::i18n::fmt(self.env.language, StringKey::ObAiModelMany, &[("n", &n)])
    }
}
