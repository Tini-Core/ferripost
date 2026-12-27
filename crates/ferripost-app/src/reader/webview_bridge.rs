//! Hardened HTML mail bridge — policy and pipeline.
//!
//! This module is deliberately GPUI-free: the security policy is pure logic,
//! fully unit-tested without a window. The GPUI container lives in
//! [`crate::reader::mail_frame_view`].
//!
//! Layers of defense, ported from the renderer and enforced natively:
//!
//! 1. **Sanitization** always goes through
//!    `ferripost_security::MailHtmlSanitizer::sanitize_with_options` — tracking
//!    pixels are stripped unconditionally, remote images are blocked by
//!    default (and counted for the banner), `cid:` inline images are
//!    raster-only. No second sanitizer lives in this crate.
//! 2. **Document** is built with `ferripost_security::build_mail_srcdoc`: its own
//!    CSP (`default-src 'none'`), a light `#ffffff` reading sheet even in dark
//!    mode.
//! 3. **Network layer**: [`wk_content_rule_list_json`] produces the
//!    `WKContentRuleList` a macOS host installs on the `WKWebView` — all
//!    `http:` traffic is always blocked, `https:` subresources are blocked
//!    unless remote content was approved, and scripts/XHR/fetch/websockets/
//!    media/fonts/popups never load whatever the scheme. `data:`/`cid:`
//!    inline content matches no rule and keeps working.
//! 4. **Navigation**: in-webview navigation is always cancelled
//!    ([`NavigationPolicy::Cancel`]); the click is classified by
//!    [`evaluate_link_click`] via `ferripost_core::link_check` (host mismatch,
//!    punycode, userinfo, IP targets) into [`LinkClickDecision`].
//! 5. **Overlay safety**: while a GPUI overlay (palette, help, menus, modals)
//!    is on top, `overlay_active` hides the native web view layer so it can
//!    never punch through app UI.
//!
//! The live reader owns the native host. AppKit integration stays in
//! `ferripost-macos`, keeping this crate free of unsafe code.

use std::collections::HashMap;

use std::sync::Arc;

use ferripost_core::{AppError, contained};
use ferripost_core::{
    LinkRisk, link_risks, link_target, link_text_mismatch, strip_tracking_params,
};
use ferripost_security::{
    InlineImage, MailHtmlSanitizer, SanitizeOptions, build_mail_srcdoc, link_texts,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use url::Url;

/// What the app should do with a clicked mail link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkClickDecision {
    /// Safe to hand to the system browser.
    OpenExternal(String),
    /// Phishing indicators — show a confirmation first.
    ConfirmSuspicious {
        href: String,
        /// Host or mail address shown in the link text ("" when the text is
        /// neither).
        display_host: String,
        /// Host or mail address the href actually leads to.
        target_host: String,
        /// Click-time risks of the target (empty when only the text mismatches).
        risks: Vec<LinkRisk>,
    },
    /// Disallowed or unparsable scheme — refuse silently, never open.
    Refuse,
}

/// A click on a link in a mail, sent to the shell.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = ferripost, no_json)]
pub struct MailLinkClicked(pub LinkClickDecision);

/// The URL schemes a mail link may use (`http`, `https`, `mailto`). Anything
/// else — `javascript:`, `file:`, `data:`, `blob:`, empty or malformed — is
/// refused outright.
const ALLOWED_LINK_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// Classifies a link click exactly like the renderer's `openAnchor`:
/// scheme allowlist first (refuse anything outside `http`/`https`/`mailto`),
/// then link-text/host mismatch, then target risks (punycode, userinfo, bare
/// IP), otherwise open externally — with tracking parameters stripped when
/// enabled.
pub fn evaluate_link_click(
    anchor_text: &str,
    href: &str,
    strip_tracking: bool,
) -> LinkClickDecision {
    let href = href.trim();
    // Scheme allowlist: parse the URL and refuse anything outside the
    // allowed schemes. Unparsable or empty hrefs are refused too.
    let scheme_ok = Url::parse(href)
        .ok()
        .is_some_and(|url| ALLOWED_LINK_SCHEMES.contains(&url.scheme()));
    if !scheme_ok {
        return LinkClickDecision::Refuse;
    }
    if let Some((shown, actual)) = link_text_mismatch(anchor_text, href) {
        return LinkClickDecision::ConfirmSuspicious {
            href: href.to_owned(),
            display_host: shown,
            target_host: actual,
            risks: link_risks(href),
        };
    }
    let risks = link_risks(href);
    if !risks.is_empty() {
        return LinkClickDecision::ConfirmSuspicious {
            href: href.to_owned(),
            display_host: String::new(),
            target_host: link_target(href),
            risks,
        };
    }
    let url = if strip_tracking {
        strip_tracking_params(href)
    } else {
        href.to_owned()
    };
    LinkClickDecision::OpenExternal(url)
}

/// Classifies a click on `url` in a mail. If several links lead there, the
/// most deceptive text counts. A link that is not found in the mail is never
/// opened without a question, because its text may have been a lie.
fn evaluate_native_click(srcdoc: &str, url: &str, strip_tracking: bool) -> LinkClickDecision {
    let target = Url::parse(url).ok();
    // The mail was parsed before without a crash, but a click must never cost
    // the app.
    let texts = contained(|| {
        link_texts(srcdoc, |href| {
            target.is_some() && Url::parse(href).ok() == target
        })
    })
    .unwrap_or_default();
    let deceptive = texts
        .iter()
        .find(|text| link_text_mismatch(text, url).is_some());
    let decision = evaluate_link_click(deceptive.map_or("", String::as_str), url, strip_tracking);
    match decision {
        LinkClickDecision::OpenExternal(_) if texts.is_empty() => {
            LinkClickDecision::ConfirmSuspicious {
                href: url.trim().to_owned(),
                display_host: String::new(),
                target_host: link_target(url),
                risks: vec![LinkRisk::UnknownText],
            }
        }
        decision => decision,
    }
}

/// The policy a native host answers a navigation request with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationPolicy {
    /// `WKNavigationActionPolicyCancel` — the web view never navigates itself.
    Cancel,
}

/// The answer to an in-webview navigation request: always cancelled, plus
/// what the app should do instead.
#[derive(Clone, Debug, PartialEq)]
pub struct NavigationDecision {
    pub policy: NavigationPolicy,
    pub link: LinkClickDecision,
}

/// The `WKContentRuleList` JSON enforcing the network-layer blocking policy.
///
/// * `http:` is blocked always, for every resource type (remote content is
///   https-only even after approval).
/// * Scripts, XHR/fetch (`raw`), websockets, beacons (`ping`), fetch,
///   CSP reports, media, fonts and popups are blocked whatever the URL —
///   mail must never execute or phone home. All resource-type tokens are
///   valid on macOS Big Sur+ (`document`, `image`, `style-sheet`, `script`,
///   `font`, `raw`, `svg-document`, `media`, `popup`, `popup-target`,
///   `ping`, `fetch`, `csp-report`, `other`, `websocket`).
/// * Unless `remote_allowed`, every `https:` subresource (images, stylesheets,
///   …) is blocked too. `data:` and `cid:` inline content matches no rule.
pub fn wk_content_rule_list_json(remote_allowed: bool) -> String {
    // Active-content types blocked whatever the scheme. Every token is a
    // valid WKContentRuleList resource-type on macOS Big Sur+.
    const ACTIVE_TYPES: [&str; 9] = [
        "script",
        "raw",
        "websocket",
        "ping",
        "fetch",
        "csp-report",
        "media",
        "font",
        "popup",
    ];
    let mut rules = vec![
        json!({
            "trigger": { "url-filter": "^http://" },
            "action": { "type": "block" }
        }),
        json!({
            "trigger": {
                "url-filter": ".*",
                "resource-type": ACTIVE_TYPES
            },
            "action": { "type": "block" }
        }),
    ];
    if !remote_allowed {
        rules.push(json!({
            "trigger": {
                "url-filter": "^https://",
                "resource-type": ["image", "style-sheet", "script", "font", "raw", "media", "websocket", "ping", "fetch", "csp-report", "popup", "svg-document", "other"]
            },
            "action": { "type": "block" }
        }));
    }
    Value::Array(rules).to_string()
}

/// Per-frame settings the composition root owns.
#[derive(Clone, Debug)]
pub struct MailFrameConfig {
    /// Persisted per-sender remote-image approval.
    pub remote_allowed: bool,
    /// Reading text scale (1.0 = default).
    pub text_scale: f32,
    /// Strip tracking parameters from opened links.
    pub strip_tracking: bool,
}

impl Default for MailFrameConfig {
    fn default() -> Self {
        Self {
            remote_allowed: false,
            text_scale: 1.0,
            strip_tracking: true,
        }
    }
}

/// A sanitized, srcdoc-ready mail frame plus the counters the UI needs.
/// `Debug` is hand-redacted: `srcdoc` is message content and must never
/// appear in diagnostics (ARCHITECTURE.md).
#[derive(Clone)]
pub struct PreparedMailFrame {
    pub srcdoc: Arc<str>,
    pub blocked_remote_images: usize,
    pub stripped_tracking_pixels: usize,
    pub remote_allowed: bool,
}

impl std::fmt::Debug for PreparedMailFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedMailFrame")
            .field("srcdoc", &format!("<{} chars>", self.srcdoc.len()))
            .field("blocked_remote_images", &self.blocked_remote_images)
            .field("stripped_tracking_pixels", &self.stripped_tracking_pixels)
            .field("remote_allowed", &self.remote_allowed)
            .finish()
    }
}

/// Runs the preparation pipeline: sanitize (fail-closed) then build the
/// srcdoc. Remote images stay blocked unless `config.remote_allowed`. A mail
/// that crashes the parser is refused like one that can't be sanitized.
pub fn prepare_mail_frame(
    html: &str,
    inline_cid_images: &HashMap<String, InlineImage>,
    config: &MailFrameConfig,
) -> Result<PreparedMailFrame, AppError> {
    let options = SanitizeOptions {
        remote_images_allowed: config.remote_allowed,
        inline_cid_images: inline_cid_images.clone(),
    };
    let prepared = contained(|| {
        let sanitized = MailHtmlSanitizer::new().sanitize_with_options(html, &options)?;
        let srcdoc = build_mail_srcdoc(&sanitized, config.remote_allowed, config.text_scale);
        Ok(PreparedMailFrame {
            srcdoc: srcdoc.into(),
            blocked_remote_images: sanitized.blocked_remote_images,
            stripped_tracking_pixels: sanitized.stripped_tracking_pixels,
            remote_allowed: config.remote_allowed,
        })
    });
    prepared.unwrap_or(Err(AppError::Unavailable))
}

/// Native and headless hosts share the same mail policy.
///
/// The host **fails closed**: if the content rule list cannot be compiled or
/// installed, loading a frame is refused (`Err`) and zero HTML reaches the
/// web view. A mail frame without its network-layer rules is never shown.
pub trait HtmlMailHost {
    /// The `WKContentRuleList` JSON for the current remote-content policy.
    fn content_rule_list_json(&self) -> String;
    /// Install/compile the content rule list. Fallible: a compile or
    /// installation failure must abort frame loading (fail closed).
    fn install_content_rules(&mut self) -> Result<(), AppError>;
    /// Whether the content rules are currently installed and active.
    fn content_rules_active(&self) -> bool;
    /// Load a sanitized frame. Refused when the content rules are not
    /// active — the network layer must never be absent.
    fn load_frame(&mut self, frame: &PreparedMailFrame) -> Result<(), AppError>;
    /// An in-webview navigation request. Always answered with
    /// [`NavigationPolicy::Cancel`]; `link` says what the app does instead.
    fn handle_navigation_request(&mut self, anchor_text: &str, href: &str) -> NavigationDecision;
    /// Hide/pause the native layer while a GPUI overlay is on top.
    fn set_overlay_active(&mut self, active: bool);
    fn is_overlay_active(&self) -> bool;
}

/// The headless host records every navigation decision and can
/// simulate a rule-list compile failure to prove the fail-closed path.
#[derive(Default)]
pub struct HeadlessMailHost {
    remote_allowed: bool,
    pub strip_tracking: bool,
    overlay_active: bool,
    pub navigation_log: Vec<NavigationDecision>,
    pub mounted_srcdoc: String,
    rules_active: bool,
    /// Test hook: simulate a WKContentRuleList compile/installation failure.
    pub simulate_rule_compile_failure: bool,
}

impl HeadlessMailHost {
    pub fn new(remote_allowed: bool, strip_tracking: bool) -> Self {
        Self {
            remote_allowed,
            strip_tracking,
            ..Default::default()
        }
    }

    pub fn unmount(&mut self) {
        self.mounted_srcdoc.clear();
    }
}

impl HtmlMailHost for HeadlessMailHost {
    fn content_rule_list_json(&self) -> String {
        wk_content_rule_list_json(self.remote_allowed)
    }

    fn install_content_rules(&mut self) -> Result<(), AppError> {
        self.unmount();
        if self.simulate_rule_compile_failure {
            self.rules_active = false;
            return Err(AppError::Unavailable);
        }
        // The headless host "compiles" the JSON by parsing it; a real host
        // would call WKContentRuleStore. Invalid JSON fails closed here.
        let json = self.content_rule_list_json();
        match serde_json::from_str::<Value>(&json) {
            Ok(Value::Array(rules)) if !rules.is_empty() => {
                self.rules_active = true;
                Ok(())
            }
            _ => {
                self.rules_active = false;
                Err(AppError::Unavailable)
            }
        }
    }

    fn content_rules_active(&self) -> bool {
        self.rules_active
    }

    fn load_frame(&mut self, frame: &PreparedMailFrame) -> Result<(), AppError> {
        if !self.rules_active || frame.remote_allowed != self.remote_allowed {
            self.unmount();
            // Fail closed: no frame loads without the network-layer rules.
            return Err(AppError::PolicyDenied);
        }
        self.mounted_srcdoc = frame.srcdoc.to_string();
        Ok(())
    }

    fn handle_navigation_request(&mut self, anchor_text: &str, href: &str) -> NavigationDecision {
        let decision = NavigationDecision {
            policy: NavigationPolicy::Cancel,
            link: evaluate_link_click(anchor_text, href, self.strip_tracking),
        };
        self.navigation_log.push(decision.clone());
        decision
    }

    fn set_overlay_active(&mut self, active: bool) {
        self.overlay_active = active;
    }

    fn is_overlay_active(&self) -> bool {
        self.overlay_active
    }
}

/// The native macOS host: implements [`HtmlMailHost`] over the
/// `ferripost_macos::webview::NativeWkWebViewBridge`. The policy
/// decisions stay in this crate; the bridge only executes them natively.
///
/// Fails closed exactly like [`HeadlessMailHost`]: a rule-list compile or
/// installation failure unmounts the web view and refuses every frame, and
/// in-webview navigation is always cancelled and classified here.
pub struct NativeMailHost {
    remote_allowed: bool,
    pub strip_tracking: bool,
    pub(super) bridge: ferripost_macos::webview::NativeWkWebViewBridge,
    pub navigation_log: Vec<NavigationDecision>,
}

impl NativeMailHost {
    fn rules_id(&self) -> &'static str {
        if self.remote_allowed {
            "ferripost-mail-allow-remote"
        } else {
            "ferripost-mail-block-remote"
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn prepare_native(&mut self) -> Result<(), AppError> {
        self.bridge
            .prepare_before_mount(self.rules_id(), &self.content_rule_list_json())
            .await
    }

    pub fn new(remote_allowed: bool, strip_tracking: bool) -> Self {
        Self {
            remote_allowed,
            strip_tracking,
            bridge: ferripost_macos::webview::NativeWkWebViewBridge::new(
                ferripost_macos::webview::WkWebViewConfig {
                    remote_allowed,
                    strip_tracking,
                },
            ),
            navigation_log: Vec::new(),
        }
    }

    /// The clicks on links in `srcdoc`, classified like everywhere else. The
    /// web view never follows a link itself. It only tells the target, so the
    /// text of the link is looked up in the mail.
    pub fn link_clicks(&mut self, srcdoc: Arc<str>) -> UnboundedReceiver<LinkClickDecision> {
        let (send, receive) = unbounded_channel();
        let strip_tracking = self.strip_tracking;
        self.bridge
            .set_navigation_callback(Some(Arc::new(move |url: &str, kind: &str| {
                if kind == "link" {
                    let _ = send.send(evaluate_native_click(&srcdoc, url, strip_tracking));
                }
            })));
        receive
    }
}

impl HtmlMailHost for NativeMailHost {
    fn content_rule_list_json(&self) -> String {
        wk_content_rule_list_json(self.remote_allowed)
    }

    fn install_content_rules(&mut self) -> Result<(), AppError> {
        let identifier = self.rules_id();
        let json = self.content_rule_list_json();
        // Fail closed: a compile/installation failure unmounts the native
        // view so no previously loaded HTML stays visible without rules.
        if let Err(error) = self.bridge.compile_and_activate_rules(identifier, &json) {
            self.bridge.unmount();
            return Err(error);
        }
        Ok(())
    }

    fn content_rules_active(&self) -> bool {
        self.bridge.rules_active()
    }

    fn load_frame(&mut self, frame: &PreparedMailFrame) -> Result<(), AppError> {
        if !self.content_rules_active() || frame.remote_allowed != self.remote_allowed {
            self.bridge.unmount();
            // Fail closed: no frame loads without the network-layer rules.
            return Err(AppError::PolicyDenied);
        }
        self.bridge.load_html(&frame.srcdoc)
    }

    fn handle_navigation_request(&mut self, anchor_text: &str, href: &str) -> NavigationDecision {
        let decision = NavigationDecision {
            policy: NavigationPolicy::Cancel,
            link: evaluate_link_click(anchor_text, href, self.strip_tracking),
        };
        self.navigation_log.push(decision.clone());
        decision
    }

    fn set_overlay_active(&mut self, active: bool) {
        self.bridge.set_overlay_active(active);
    }

    fn is_overlay_active(&self) -> bool {
        self.bridge.overlay_active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_core::LinkRisk;

    #[test]
    fn content_rules_block_http_always_and_https_unless_allowed() {
        let blocked: Value =
            serde_json::from_str(&wk_content_rule_list_json(false)).expect("valid rule JSON");
        let rules = blocked.as_array().expect("rule array");
        assert_eq!(rules.len(), 3);
        // http: always blocked, no resource-type restriction.
        assert_eq!(rules[0]["trigger"]["url-filter"], "^http://");
        assert!(rules[0]["trigger"].get("resource-type").is_none());
        assert_eq!(rules[0]["action"]["type"], "block");
        // Active content blocked whatever the scheme — including ping,
        // fetch and csp-report so no beacon/report egress slips through.
        let active = rules[1]["trigger"]["resource-type"]
            .as_array()
            .expect("resource types");
        for kind in [
            "script",
            "raw",
            "websocket",
            "ping",
            "fetch",
            "csp-report",
            "media",
            "font",
            "popup",
        ] {
            assert!(active.contains(&json!(kind)), "missing {kind}");
        }
        // https subresources blocked while remote content is not allowed.
        assert_eq!(rules[2]["trigger"]["url-filter"], "^https://");
        assert_eq!(rules[2]["action"]["type"], "block");
        let https_types = rules[2]["trigger"]["resource-type"]
            .as_array()
            .expect("https resource types");
        for kind in ["ping", "fetch", "csp-report", "websocket"] {
            assert!(
                https_types.contains(&json!(kind)),
                "https rule missing {kind}"
            );
        }

        let allowed: Value =
            serde_json::from_str(&wk_content_rule_list_json(true)).expect("valid rule JSON");
        let rules = allowed.as_array().expect("rule array");
        assert_eq!(rules.len(), 2, "no https rule once remote is allowed");
        assert_eq!(rules[0]["trigger"]["url-filter"], "^http://");
    }

    #[test]
    fn prepare_blocks_remote_images_by_default_and_counts_them() {
        let html = "<p>Hi</p><img src=\"https://tracker.example/pixel.png\" width=\"400\" height=\"300\"><img src=\"https://tracker.example/t.gif\" width=\"1\" height=\"1\">";
        let frame = prepare_mail_frame(html, &HashMap::new(), &MailFrameConfig::default())
            .expect("prepares");
        // The 1x1 tracking pixel is stripped unconditionally and never counted.
        assert_eq!(frame.stripped_tracking_pixels, 1);
        assert_eq!(frame.blocked_remote_images, 1);
        assert!(!frame.remote_allowed);
        // Light reading sheet even in dark mode, own CSP.
        assert!(frame.srcdoc.contains("background:#ffffff"));
        assert!(frame.srcdoc.contains("default-src 'none'"));
        assert!(!frame.srcdoc.contains("https://tracker.example/pixel.png"));
    }

    #[test]
    fn prepare_loads_remote_images_only_when_allowed() {
        let html = "<img src=\"https://images.example/pic.png\" width=\"400\" height=\"300\">";
        let config = MailFrameConfig {
            remote_allowed: true,
            ..Default::default()
        };
        let frame = prepare_mail_frame(html, &HashMap::new(), &config).expect("prepares");
        assert_eq!(frame.blocked_remote_images, 0);
        assert!(frame.srcdoc.contains("https://images.example/pic.png"));
        assert!(frame.srcdoc.contains("img-src data: cid: https:"));
    }

    #[test]
    fn prepared_frame_debug_redacts_srcdoc() {
        let html = "<p>Secret mail body content</p>";
        let frame = prepare_mail_frame(html, &HashMap::new(), &MailFrameConfig::default())
            .expect("prepares");
        let debug = format!("{frame:?}");
        assert!(
            !debug.contains("Secret mail body content"),
            "srcdoc leaked into Debug: {debug}"
        );
        assert!(
            !debug.contains("<p>"),
            "raw HTML leaked into Debug: {debug}"
        );
    }

    #[test]
    fn navigation_is_always_cancelled_and_classified() {
        let mut host = HeadlessMailHost::new(false, true);
        // Safe link: cancelled in the web view, opened externally without trackers.
        let decision =
            host.handle_navigation_request("Example", "https://example.com/p?utm_source=x&id=42");
        assert_eq!(decision.policy, NavigationPolicy::Cancel);
        assert_eq!(
            decision.link,
            LinkClickDecision::OpenExternal("https://example.com/p?id=42".to_owned())
        );
        // Host mismatch between link text and target.
        let decision = host.handle_navigation_request("paypal.com", "https://evil.example/");
        assert_eq!(decision.policy, NavigationPolicy::Cancel);
        match decision.link {
            LinkClickDecision::ConfirmSuspicious {
                display_host,
                target_host,
                ..
            } => {
                assert_eq!(display_host, "paypal.com");
                assert_eq!(target_host, "evil.example");
            }
            other => panic!("expected ConfirmSuspicious, got {other:?}"),
        }
        // Punycode target.
        let decision = host.handle_navigation_request("look", "https://xn--pypal-4ve.com/");
        match decision.link {
            LinkClickDecision::ConfirmSuspicious { risks, .. } => {
                assert_eq!(risks, vec![LinkRisk::Punycode]);
            }
            other => panic!("expected ConfirmSuspicious, got {other:?}"),
        }
        // Userinfo credentials hidden in the target.
        let decision = host.handle_navigation_request("bank", "https://bank.example@evil.example/");
        match decision.link {
            LinkClickDecision::ConfirmSuspicious { risks, .. } => {
                assert!(risks.contains(&LinkRisk::Credentials));
            }
            other => panic!("expected ConfirmSuspicious, got {other:?}"),
        }
        assert_eq!(host.navigation_log.len(), 4);
    }

    #[test]
    fn link_scheme_allowlist_refuses_dangerous_schemes() {
        // javascript: URLs are refused outright.
        assert_eq!(
            evaluate_link_click("click", "javascript:alert(1)", true),
            LinkClickDecision::Refuse
        );
        // file: URLs are refused.
        assert_eq!(
            evaluate_link_click("file", "file:///etc/passwd", true),
            LinkClickDecision::Refuse
        );
        // data: URLs are refused.
        assert_eq!(
            evaluate_link_click("data", "data:text/html,<script>alert(1)</script>", true),
            LinkClickDecision::Refuse
        );
        // blob: URLs are refused.
        assert_eq!(
            evaluate_link_click("blob", "blob:https://example.com/uuid", true),
            LinkClickDecision::Refuse
        );
        // Empty and malformed URLs are refused.
        assert_eq!(
            evaluate_link_click("empty", "", true),
            LinkClickDecision::Refuse
        );
        assert_eq!(
            evaluate_link_click("bad", "not a url at all", true),
            LinkClickDecision::Refuse
        );
        assert_eq!(
            evaluate_link_click("bad", "://missing-scheme", true),
            LinkClickDecision::Refuse
        );
        // Valid https: and mailto: links pass through.
        assert_eq!(
            evaluate_link_click("Example", "https://example.com/p?id=42", true),
            LinkClickDecision::OpenExternal("https://example.com/p?id=42".to_owned())
        );
        assert_eq!(
            evaluate_link_click("write", "mailto:anna@example.com", true),
            LinkClickDecision::OpenExternal("mailto:anna@example.com".to_owned())
        );
        // Plain http: is allowed by the scheme check (the WKContentRuleList
        // blocks http: subresources; top-level navigation is a separate
        // decision the host makes).
        assert!(matches!(
            evaluate_link_click("Example", "http://example.com/", true),
            LinkClickDecision::OpenExternal(_)
        ));
    }

    #[test]
    fn tracking_params_stripping_is_optional() {
        let href = "https://example.com/p?utm_source=x&id=42";
        assert_eq!(
            evaluate_link_click("Example", href, true),
            LinkClickDecision::OpenExternal("https://example.com/p?id=42".to_owned())
        );
        assert_eq!(
            evaluate_link_click("Example", href, false),
            LinkClickDecision::OpenExternal(href.to_owned())
        );
        // mailto: links pass through untouched.
        assert_eq!(
            evaluate_link_click("write", "mailto:anna@example.com", true),
            LinkClickDecision::OpenExternal("mailto:anna@example.com".to_owned())
        );
    }

    #[test]
    fn host_fails_closed_when_rule_list_compile_fails() {
        let mut host = HeadlessMailHost::new(false, true);
        let frame = prepare_mail_frame("<p>hi</p>", &HashMap::new(), &MailFrameConfig::default())
            .expect("prepares");

        // Without installed rules, loading a frame is refused (fail closed).
        assert!(!host.content_rules_active());
        assert!(host.load_frame(&frame).is_err());
        assert!(host.mounted_srcdoc.is_empty(), "no HTML may load");

        // A simulated compile failure keeps the rules inactive.
        host.simulate_rule_compile_failure = true;
        assert!(host.install_content_rules().is_err());
        assert!(!host.content_rules_active());
        assert!(host.load_frame(&frame).is_err());
        assert!(host.mounted_srcdoc.is_empty(), "zero HTML loaded");

        // With valid rules installed, the frame loads.
        host.simulate_rule_compile_failure = false;
        assert!(host.install_content_rules().is_ok());
        assert!(host.content_rules_active());
        assert!(host.load_frame(&frame).is_ok());
        assert!(!host.mounted_srcdoc.is_empty());
        host.simulate_rule_compile_failure = true;
        assert!(host.install_content_rules().is_err());
        assert!(host.mounted_srcdoc.is_empty());
        let mut permissive = HeadlessMailHost::new(true, true);
        permissive.install_content_rules().expect("rules");
        assert!(permissive.load_frame(&frame).is_err());
    }

    #[test]
    fn a_native_click_knows_the_text_of_its_link() {
        let mail = r#"<a href="https://evil.example/a?x=1&amp;y=2">https://<b>bank.example</b></a>
            <a href="https://evil.example/b">https://evil.example/b</a>
            <a href="https://BANK.example">Our site</a>"#;
        assert!(matches!(
            evaluate_native_click(mail, "https://evil.example/a?x=1&y=2", true),
            LinkClickDecision::ConfirmSuspicious { display_host, .. }
                if display_host == "bank.example"
        ));
        for harmless in ["https://evil.example/b", "https://bank.example/"] {
            assert_eq!(
                evaluate_native_click(mail, harmless, true),
                LinkClickDecision::OpenExternal(harmless.to_owned())
            );
        }
    }

    #[test]
    fn a_native_click_is_not_fooled_by_the_markup() {
        let is_warned = |mail: &str, url: &str| {
            matches!(
                evaluate_native_click(mail, url, true),
                LinkClickDecision::ConfirmSuspicious { display_host, .. }
                    if display_host == "bank.example" || display_host == "help@bank.example"
            )
        };
        let evil = "https://evil.example/a";
        for mail in [
            r#"<a title=">" href="https://evil.example/a">bank.example</a>"#,
            r#"<a href="https&#58;//evil.example/a">bank.example</a>"#,
            r#"<a href="https://evil.example/a">bank&period;example</a>"#,
            r#"<a href="https://evil.example/a"><i style="display:none">x </i>bank.example</a>"#,
            r#"<a href="https://evil.example/a"><img alt="bank.example"></a>"#,
            r#"<a href="https://evil.example/a">More</a>
               <a href="https://evil.example/a">bank.example</a>"#,
            r#"<map><area href="https://evil.example/a" alt="bank.example"></map>"#,
        ] {
            assert!(is_warned(mail, evil), "{mail}");
        }
        assert!(is_warned(
            r#"<a href="mailto:x@evil.example">help@bank.example</a>"#,
            "mailto:x@evil.example"
        ));
    }

    #[test]
    fn a_link_that_the_mail_does_not_have_is_questioned() {
        let mail = r#"<a href="https://evil.example/a">bank.example</a>"#;
        assert_eq!(
            evaluate_native_click(mail, "https://evil.example/b?utm_source=x", true),
            LinkClickDecision::ConfirmSuspicious {
                href: "https://evil.example/b?utm_source=x".to_owned(),
                display_host: String::new(),
                target_host: "evil.example".to_owned(),
                risks: vec![LinkRisk::UnknownText],
            }
        );
        assert_eq!(
            evaluate_native_click(mail, "javascript:alert(1)", true),
            LinkClickDecision::Refuse
        );
    }

    #[test]
    fn overlay_active_hides_the_native_layer() {
        let mut host = HeadlessMailHost::new(false, true);
        assert!(!host.is_overlay_active());
        host.set_overlay_active(true);
        assert!(host.is_overlay_active());
    }
}
