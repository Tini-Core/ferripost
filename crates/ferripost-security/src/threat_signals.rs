//! Local, rule-based spam and phishing signals (no AI, no network).
//!
//! Every signal has a weight for phishing and one for spam; the sums are the
//! local scores. They also go into the decision model's state as context and
//! are shown as warning signs above a message.
//!
//! Registrable domains come from the Public Suffix List, so sibling tenants of
//! a hosting platform (`evil.github.io` and `trusted.github.io`) never count as
//! the same site. IDN labels are decoded before the look-alike checks.

mod analyzers;
mod data;
mod domains;

use analyzers::{
    analyze_attachments, analyze_auth, analyze_forms_and_pressure, analyze_links,
    analyze_script_tricks, analyze_sender, analyze_spam_patterns,
};
pub use analyzers::{extract_links, link_texts};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreatLevel {
    Clear,
    Suspicious,
    Dangerous,
}

/// Result of an SPF, DKIM or DMARC check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthResult {
    /// No header, or a result that says nothing (`none`, `neutral`, errors).
    #[default]
    None,
    Pass,
    Fail,
    Softfail,
}

/// Declares the signal kinds with their stored code and whether they count.
macro_rules! signal_kinds {
    ($($kind:ident => ($code:literal, $counted:literal),)+) => {
        /// The kind of one detected signal.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum ThreatSignalKind { $($kind,)+ }

        impl ThreatSignalKind {
            pub const ALL: &'static [Self] = &[$(Self::$kind,)+];

            /// Machine-readable name, as stored in `ai_decisions`.
            pub fn code(self) -> &'static str {
                match self { $(Self::$kind => $code,)+ }
            }

            /// Whether the number of findings is part of the message.
            pub fn is_counted(self) -> bool {
                match self { $(Self::$kind => $counted,)+ }
            }
        }
    };
}

signal_kinds! {
    LinkMismatch => ("link_mismatch", true),
    IpLink => ("ip_link", true),
    PunycodeLink => ("punycode_link", true),
    HomoglyphLink => ("homoglyph_link", true),
    LookalikeLink => ("lookalike_link", true),
    UserinfoLink => ("userinfo_link", true),
    ScriptLink => ("script_link", true),
    ShortenerLink => ("shortener_link", true),
    MixedScript => ("mixed_script", true),
    DangerousAttachment => ("dangerous_attachment", true),
    MacroAttachment => ("macro_attachment", true),
    HtmlAttachment => ("html_attachment", true),
    DoubleExtension => ("double_extension", true),
    SpamPhrases => ("spam_phrases", true),
    DisplayNameDomain => ("display_name_domain", false),
    ReplyToDiffers => ("reply_to_differs", false),
    HomoglyphSender => ("homoglyph_sender", false),
    LookalikeSender => ("lookalike_sender", false),
    BrandFreemail => ("brand_freemail", false),
    BrandOtherDomain => ("brand_other_domain", false),
    ExecutiveFreemail => ("executive_freemail", false),
    DmarcFail => ("dmarc_fail", false),
    AuthFail => ("auth_fail", false),
    ServerSpam => ("server_spam", false),
    InvisibleChars => ("invisible_chars", false),
    BidiControl => ("bidi_control", false),
    CredentialForm => ("credential_form", false),
    UrgencyLanguage => ("urgency_language", false),
    SensitiveRequest => ("sensitive_request", false),
    ConfidentialPayment => ("confidential_payment", false),
    ShoutingSubject => ("shouting_subject", false),
    ImageOnly => ("image_only", false),
    HiddenText => ("hidden_text", false),
}

/// One detected signal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreatSignal {
    pub kind: ThreatSignalKind,
    pub count: usize,
    pub phishing: u32,
    pub spam: u32,
    /// English line for the decision model's state text.
    pub line: String,
}

impl ThreatSignal {
    /// `link_mismatch:2` for counted signals, otherwise just the name.
    pub fn code(&self) -> String {
        if self.kind.is_counted() {
            format!("{}:{}", self.kind.code(), self.count)
        } else {
            self.kind.code().to_owned()
        }
    }
}

/// All local signals of one message with their summed scores.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailSignals {
    pub signals: Vec<ThreatSignal>,
    pub phishing_score: u32,
    pub spam_score: u32,
}

impl MailSignals {
    pub fn codes(&self) -> Vec<String> {
        self.signals.iter().map(ThreatSignal::code).collect()
    }

    fn add(&mut self, kind: ThreatSignalKind, count: usize, weights: (u32, u32), line: String) {
        self.signals.push(ThreatSignal {
            kind,
            count,
            phishing: weights.0,
            spam: weights.1,
            line,
        });
    }
}

/// Everything the rules look at. All of it is already stored locally.
#[derive(Clone, Debug, Default)]
pub struct ThreatInput {
    pub sender_name: Option<String>,
    pub sender_address: Option<String>,
    pub reply_to: Vec<String>,
    pub subject: String,
    pub html: String,
    /// Plain text of the mail (`text/plain`, or derived from the HTML).
    pub text: String,
    pub attachment_names: Vec<String>,
    pub spf: AuthResult,
    pub dkim: AuthResult,
    pub dmarc: AuthResult,
    /// The mail server itself flagged the mail as spam.
    pub server_spam_flag: bool,
    /// The account owner has written to this sender before.
    pub known_sender: bool,
}

const MAX_SCORE: u32 = 20;

/// Computes the local signals and scores of one message.
pub fn mail_signals(input: &ThreatInput) -> MailSignals {
    let mut out = MailSignals::default();
    let html = data::cap(&input.html, data::MAX_HTML_SCAN);
    let text = data::cap(&input.text, data::MAX_TEXT_SCAN);

    analyze_sender(input, &mut out);
    analyze_auth(input, &mut out);
    analyze_script_tricks(input, html, text, &mut out);
    let has_links = analyze_links(html, text, &mut out);
    analyze_forms_and_pressure(html, &input.subject, text, has_links, &mut out);
    analyze_attachments(&input.attachment_names, &mut out);
    analyze_spam_patterns(html, &input.subject, text, &mut out);

    let phishing: u32 = out.signals.iter().map(|s| s.phishing).sum();
    let mut spam: u32 = out.signals.iter().map(|s| s.spam).sum();
    if input.known_sender {
        // A known contact rarely sends spam; phishing from a hijacked
        // account stays possible.
        spam = spam.saturating_sub(2);
    }
    out.phishing_score = phishing.min(MAX_SCORE);
    out.spam_score = spam.min(MAX_SCORE);
    out
}

/// From this model score (0..=2) on, a mail counts as likely phishing or spam.
pub const MODEL_SCORE_HIGH: f64 = 1.4;
/// From this model score on, a mail counts as suspicious.
pub const MODEL_SCORE_SUSPICIOUS: f64 = 0.8;
const RULES_SUSPICIOUS: u32 = 3;
const RULES_PHISHING_HIGH: u32 = 6;
const RULES_SPAM_HIGH: u32 = 5;

/// Combines the model score (`None` without a decision model) with the local
/// score. The model alone is enough for the highest level, a medium model
/// score needs local signals, and very strong local signals warn on their own.
fn combined_level(model: Option<f64>, rules: u32, rules_high: u32) -> ThreatLevel {
    let model = model.filter(|score| score.is_finite());
    let rules_suspicious = rules >= RULES_SUSPICIOUS;
    if rules >= rules_high
        || model.is_some_and(|score| {
            score >= MODEL_SCORE_HIGH || (score >= MODEL_SCORE_SUSPICIOUS && rules_suspicious)
        })
    {
        ThreatLevel::Dangerous
    } else if rules_suspicious || model.is_some_and(|score| score >= MODEL_SCORE_SUSPICIOUS) {
        ThreatLevel::Suspicious
    } else {
        ThreatLevel::Clear
    }
}

/// One verdict: the level and what it is based on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThreatVerdict {
    pub level: ThreatLevel,
    /// Model score 0..=2, `None` without a model verdict.
    pub model_score: Option<f64>,
    pub rules_score: u32,
}

impl ThreatVerdict {
    /// The highest level, and the model itself found it at least suspicious.
    /// Local rules alone never move a message.
    pub fn confirmed_by_model(&self) -> bool {
        self.level == ThreatLevel::Dangerous
            && self
                .model_score
                .is_some_and(|score| score >= MODEL_SCORE_SUSPICIOUS)
    }
}

/// The security report shown above a message.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreatAssessment {
    pub phishing: ThreatVerdict,
    pub spam: ThreatVerdict,
    pub signals: Vec<ThreatSignal>,
    /// Model that gave the verdict; `None` means local rules only.
    pub model: Option<String>,
    /// The message is already in the junk folder.
    pub in_junk: bool,
}

impl ThreatAssessment {
    /// A decision model has not judged both questions yet.
    pub fn needs_model_check(&self) -> bool {
        self.phishing.model_score.is_none() || self.spam.model_score.is_none()
    }

    /// Spam or phishing at the highest level, backed by the model.
    pub fn confirmed_by_model(&self) -> bool {
        self.phishing.confirmed_by_model() || self.spam.confirmed_by_model()
    }

    /// Combines local signals with a stored model verdict
    /// (`(model, phishing, spam)`).
    pub fn new(
        signals: MailSignals,
        model: Option<(String, Option<f64>, Option<f64>)>,
        in_junk: bool,
    ) -> Self {
        let (model, phishing, spam) = match model {
            Some((name, phishing, spam)) => (Some(name), phishing, spam),
            None => (None, None, None),
        };
        Self {
            phishing: ThreatVerdict {
                level: combined_level(phishing, signals.phishing_score, RULES_PHISHING_HIGH),
                model_score: phishing,
                rules_score: signals.phishing_score,
            },
            spam: ThreatVerdict {
                level: combined_level(spam, signals.spam_score, RULES_SPAM_HIGH),
                model_score: spam,
                rules_score: signals.spam_score,
            },
            signals: signals.signals,
            model,
            in_junk,
        }
    }
}

#[cfg(test)]
mod tests;
