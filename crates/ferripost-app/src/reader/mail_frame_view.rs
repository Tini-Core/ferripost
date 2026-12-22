//! The GPUI mail frame container.
//!
//! [`MailFrameView`] renders the remote-image banner ("N remote images
//! blocked" + "Show" + "Always for {sender}" — the latter only for verified
//! sender domains and never for end-to-end encrypted mail), mounts the native
//! web view host bounds and collapses quoted HTML behind a toggle. All
//! sanitization and link policy comes from [`crate::reader::webview_bridge`];
//! this module only owns presentation state.
//!
//! GPUI owns the native host for exactly the consecutive frames in which
//! its keyed element is present. Dropping that state detaches the NSView.

use crate::icons::{IconKind, icon_with_stroke};
use crate::type_scale::TypeScale as _;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use ferripost_core::i18n::StringKey;
use ferripost_security::InlineImage;
use gpui::prelude::*;
use gpui::{App, ClickEvent, SharedString, Window, div, px, rgb};

use crate::reader::webview_bridge::{
    LinkClickDecision, MailFrameConfig, PreparedMailFrame, prepare_mail_frame,
};
use crate::reader::{LinkHandler, ReaderEnv};
use crate::theme::Palette;

/// The "Always allow from {sender}" callback.
type AllowSenderHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Everything [`MailFrameView`] needs, assembled by the composition root.
#[derive(Clone, Debug, Default)]
pub struct MailFrameInput {
    /// Raw (unsanitized) visible HTML — already quote-split by the caller.
    pub html: String,
    /// Raw quoted HTML, collapsed behind a toggle when present.
    pub quoted_html: Option<String>,
    /// Inline `cid:` images keyed by content id (raster only).
    pub inline_cid_images: Arc<HashMap<String, InlineImage>>,
    /// Sender address for the "Always allow" action.
    pub from_addr: Option<String>,
    /// The sender domain passed SPF/DKIM/DMARC — only then may the user
    /// approve remote images permanently for this sender.
    pub sender_domain_verified: bool,
    /// End-to-end encrypted mail never offers "Always allow" (the sender
    /// address inside the encrypted part is not spoofable proof here).
    pub e2e_encrypted: bool,
    pub config: MailFrameConfig,
}

impl MailFrameInput {
    pub fn new(html: impl Into<String>) -> Self {
        Self {
            html: html.into(),
            ..Default::default()
        }
    }
}

/// The native mail frame container: remote-image banner, the web view host
/// bounds and the collapsible quote.
pub struct MailFrameView {
    env: ReaderEnv,
    input: MailFrameInput,
    frame: Option<PreparedMailFrame>,
    quoted_frame: Option<PreparedMailFrame>,
    show_remote: bool,
    allow_sender: bool,
    show_quote: bool,
    on_link: Option<LinkHandler>,
    on_allow_sender: Option<AllowSenderHandler>,
    /// Classified link clicks forwarded by the native web view delegate,
    /// drained each render and emitted through `on_link`.
    pending_links: Arc<Mutex<Vec<LinkClickDecision>>>,
}

impl MailFrameView {
    pub fn new(env: ReaderEnv, input: MailFrameInput, _cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            env,
            input,
            frame: None,
            quoted_frame: None,
            show_remote: false,
            allow_sender: false,
            show_quote: false,
            on_link: None,
            on_allow_sender: None,
            pending_links: Arc::new(Mutex::new(Vec::new())),
        };
        view.reprepare();
        view
    }

    pub fn on_link(
        mut self,
        f: impl Fn(&LinkClickDecision, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_link = Some(Rc::new(f));
        self
    }

    pub fn on_allow_sender(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_allow_sender = Some(Rc::new(f));
        self
    }

    /// Sets the link handler after construction (for parent event wiring).
    pub fn set_on_link(&mut self, f: impl Fn(&LinkClickDecision, &mut Window, &mut App) + 'static) {
        self.on_link = Some(Rc::new(f));
    }

    /// Sets the allow-sender handler after construction (for parent event
    /// wiring).
    pub fn set_on_allow_sender(&mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_allow_sender = Some(Rc::new(f));
    }

    /// Remote content is shown when the sender is approved persistently, or
    /// the user tapped "Show"/"Always allow" for this frame.
    pub fn effective_remote_allowed(&self) -> bool {
        self.input.config.remote_allowed || self.show_remote || self.allow_sender
    }

    /// The banner shows while remote images were blocked and not yet approved.
    pub fn remote_banner_visible(&self) -> bool {
        !self.effective_remote_allowed()
            && self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.blocked_remote_images > 0)
    }

    /// "Always allow from {sender}" only for verified sender domains and
    /// never for end-to-end encrypted mail.
    pub fn always_allow_visible(&self) -> bool {
        self.remote_banner_visible()
            && self.input.from_addr.is_some()
            && self.input.sender_domain_verified
            && !self.input.e2e_encrypted
    }

    pub fn frame(&self) -> Option<&PreparedMailFrame> {
        self.frame.as_ref()
    }

    pub fn quoted_frame(&self) -> Option<&PreparedMailFrame> {
        self.quoted_frame.as_ref()
    }

    pub fn show_quote(&self) -> bool {
        self.show_quote
    }

    pub fn native_layer_visible(&self) -> bool {
        self.frame
            .as_ref()
            .is_some_and(PreparedMailFrame::native_layer_visible)
    }

    /// GPUI overlays call this so the native layer never punches through.
    pub fn set_overlay_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.input.config.overlay_active = active;
        if let Some(frame) = &mut self.frame {
            frame.overlay_active = active;
        }
        if let Some(frame) = &mut self.quoted_frame {
            frame.overlay_active = active;
        }
        cx.notify();
    }

    pub fn toggle_quote(&mut self, cx: &mut Context<Self>) {
        self.show_quote = !self.show_quote;
        cx.notify();
    }

    fn set_show_remote(&mut self, cx: &mut Context<Self>) {
        self.show_remote = true;
        self.reprepare();
        cx.notify();
    }

    fn set_allow_sender(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.allow_sender = true;
        if let (Some(addr), Some(callback)) =
            (self.input.from_addr.clone(), self.on_allow_sender.clone())
        {
            callback(&addr, window, cx);
        }
        self.reprepare();
        cx.notify();
    }

    /// Routes a link decision to the app (open externally / confirm).
    pub fn emit_link_decision(
        &self,
        decision: &LinkClickDecision,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(callback) = &self.on_link {
            callback(decision, window, cx);
        }
    }

    fn reprepare(&mut self) {
        let mut config = self.input.config.clone();
        config.remote_allowed = self.effective_remote_allowed();
        self.frame =
            prepare_mail_frame(&self.input.html, &self.input.inline_cid_images, &config).ok();
        self.quoted_frame =
            self.input.quoted_html.as_ref().and_then(|html| {
                prepare_mail_frame(html, &self.input.inline_cid_images, &config).ok()
            });
    }

    fn remote_banner(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self
            .frame
            .as_ref()
            .map_or(0, |frame| frame.blocked_remote_images);
        let n = count.to_string();
        let text: SharedString = if count == 1 {
            self.env.t(StringKey::RemoteImagesBlockedOne).into()
        } else {
            self.env
                .fmt(StringKey::RemoteImagesBlocked, &[("n", &n)])
                .into()
        };
        // SECURITY: "Always allow from {sender}" is a persistent approval —
        // only ever render it when `always_allow_visible()` holds (verified
        // sender domain, not end-to-end encrypted, banner actually showing).
        // Building it from `from_addr` alone would offer a permanent allow
        // for spoofed or encrypted mail.
        let always_allow = self.always_allow_visible().then(|| {
            let addr = self.input.from_addr.clone().unwrap_or_default();
            let label = self
                .env
                .fmt(StringKey::RemoteImagesAllowSender, &[("addr", &addr)]);
            banner_link("always-allow-sender", label, p).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.set_allow_sender(window, cx)),
            )
        });
        div()
            .debug_selector(|| "remote-images-banner".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(4.))
            .mb(px(12.))
            .fs_sm()
            .text_color(rgb(p.text2))
            .child(icon_with_stroke(IconKind::Image, 16., 1.75, rgb(p.text2)))
            .child(div().child(text))
            .child(
                banner_link(
                    "show-remote-images",
                    self.env.t(StringKey::RemoteImagesShow),
                    p,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.set_show_remote(cx))),
            )
            .children(always_allow)
    }

    fn quote_toggle(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let label = if self.show_quote {
            self.env.t(StringKey::QuoteHide)
        } else {
            self.env.t(StringKey::QuoteShow)
        };
        div()
            .id("quote-toggle")
            .debug_selector(|| "quote-toggle".into())
            .cursor_pointer()
            .fs_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(p.text2))
            .hover(|el| el.text_color(rgb(p.text)))
            .border_b_1()
            .border_color(rgb(p.border))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_quote(cx)))
            .child(format!("↳ {label}"))
    }

    // Only the native mail view on macOS uses the window and the frame.
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    fn host_bounds(
        &self,
        quoted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (selector, frame, html) = if quoted {
            (
                "mail-webview-host-quoted",
                self.quoted_frame(),
                self.input.quoted_html.as_deref().unwrap_or_default(),
            )
        } else {
            ("mail-webview-host", self.frame(), self.input.html.as_str())
        };
        let surface = div()
            .debug_selector(move || selector.into())
            .w_full()
            .max_w(px(680.))
            .min_h(px(120.))
            .bg(rgb(0xffffff))
            .text_color(rgb(0x202020));
        #[cfg(target_os = "macos")]
        if let Some(frame) = frame {
            let strip = self.input.config.strip_tracking;
            let pending_links = self.pending_links.clone();
            // Each message and each remote-content approval gets a separate
            // lifetime. Never reuse a permissive host for a blocked document.
            let state = window.with_id((selector, cx.entity_id()), |window| {
                window.use_keyed_state(
                    if frame.remote_allowed {
                        "approved"
                    } else {
                        "blocked"
                    },
                    cx,
                    |_, cx| NativeSurface::start(frame.clone(), strip, pending_links, cx),
                )
            });
            if !matches!(state.read(cx), NativeSurface::Failed) {
                return surface.child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            let visible = bounds.intersect(&window.content_mask().bounds);
                            state.update(cx, |surface, cx| surface.paint(visible, window, cx));
                        },
                    )
                    .w_full()
                    .h(px(320.)),
                );
            }
        }
        surface.child(ferripost_mail::mime::html_to_text(html))
    }
}

#[cfg(target_os = "macos")]
enum NativeSurface {
    Preparing,
    Ready(crate::reader::NativeMailHost, PreparedMailFrame),
    Failed,
}

#[cfg(target_os = "macos")]
impl NativeSurface {
    fn start(
        frame: PreparedMailFrame,
        strip: bool,
        pending_links: Arc<Mutex<Vec<LinkClickDecision>>>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn(async move |surface, cx| {
            let mut host = crate::reader::NativeMailHost::new(frame.remote_allowed, strip);
            // Route in-webview link clicks through the link policy instead of
            // silently dropping them; the view drains the queue each render.
            host.install_navigation_callback(pending_links);
            let result = host.prepare_native().await;
            let _ = surface.update(cx, |surface, cx| {
                *surface = if result.is_ok() {
                    Self::Ready(host, frame)
                } else {
                    Self::Failed
                };
                cx.notify();
            });
        })
        .detach();
        Self::Preparing
    }

    fn paint(
        &mut self,
        bounds: gpui::Bounds<gpui::Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        use crate::reader::HtmlMailHost;
        let Self::Ready(host, frame) = self else {
            return;
        };
        if bounds.is_empty() {
            host.set_overlay_active(true);
            return;
        }
        let mount = if host.bridge.is_mounted() {
            Ok(())
        } else {
            host.bridge
                .mount_in_window(window)
                .and_then(|_| host.load_frame(frame))
        };
        let points = |value: gpui::Pixels| f64::from(f32::from(value));
        // GPUI measures from the top left. AppKit's GPUIView is unflipped.
        if mount
            .and_then(|_| {
                host.bridge.set_frame(
                    points(bounds.left()),
                    points(window.viewport_size().height - bounds.bottom()),
                    points(bounds.size.width),
                    points(bounds.size.height),
                )
            })
            .is_err()
        {
            *self = Self::Failed;
            cx.notify();
        } else {
            host.set_overlay_active(false);
        }
    }
}

/// A text button in the row above mail with blocked images.
fn banner_link(
    id: &'static str,
    label: impl Into<SharedString>,
    p: &Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .cursor_pointer()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(p.accent))
        .hover(|el| el.underline())
        .child(label.into())
}

impl Render for MailFrameView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Route link clicks the native web view delegate forwarded through
        // the `on_link` callback (open safe URLs externally / confirm
        // suspicious ones) instead of silently dropping them. The native
        // callback cannot hold `&mut App`, so it only classifies and queues;
        // render is the one place with both `&mut Window` and `&mut App`.
        let drained: Vec<LinkClickDecision> = self
            .pending_links
            .lock()
            .map(|mut queue| queue.drain(..).collect())
            .unwrap_or_default();
        for decision in &drained {
            self.emit_link_decision(decision, window, cx);
        }
        let p = self.env.palette();
        let overlay_active = self.input.config.overlay_active;
        let banner = self.remote_banner_visible();
        let has_quote = self.quoted_frame.is_some();
        let show_quote = self.show_quote && has_quote;
        div()
            .debug_selector(|| "mail-frame".into())
            .flex()
            .flex_col()
            .gap_2()
            .when(banner, |el| el.child(self.remote_banner(p, cx)))
            .when(!overlay_active, |el| {
                el.child(self.host_bounds(false, window, cx))
            })
            .when(has_quote, |el| {
                el.child(div().flex().child(self.quote_toggle(p, cx)))
            })
            .when(show_quote && !overlay_active, |el| {
                el.child(self.host_bounds(true, window, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    #[gpui::test]
    fn mail_frame_view_renders_banner_host_and_quote(cx: &mut TestAppContext) {
        let html =
            "<p>Hi</p><img src=\"https://tracker.example/a.png\" width=\"400\" height=\"300\">";
        let input = MailFrameInput {
            html: html.to_owned(),
            quoted_html: Some("<div class=\"gmail_quote\">earlier</div>".to_owned()),
            from_addr: Some("anna@example.com".to_owned()),
            sender_domain_verified: true,
            ..Default::default()
        };
        let (view, cx) = cx.add_window_view(|_, cx| MailFrameView::new(env(), input, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.remote_banner_visible());
            assert!(view.always_allow_visible());
            assert!(view.native_layer_visible());
            assert!(view.quoted_frame().is_some());
            assert!(!view.show_quote());
        });
        assert!(cx.debug_bounds("remote-images-banner").is_some());
        assert!(cx.debug_bounds("mail-webview-host").is_some());
        assert!(cx.debug_bounds("quote-toggle").is_some());
        assert!(cx.debug_bounds("mail-webview-host-quoted").is_none());

        // Expanding the quote mounts the second host bounds.
        cx.update(|_, app| {
            view.update(app, |view, cx| view.toggle_quote(cx));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.show_quote()));
        assert!(cx.debug_bounds("mail-webview-host-quoted").is_some());
    }

    #[gpui::test]
    fn mail_frame_view_suppresses_always_allow_for_e2e_and_unverified(cx: &mut TestAppContext) {
        let html = "<img src=\"https://tracker.example/a.png\" width=\"400\" height=\"300\">";
        for (verified, e2e, expected) in [
            (true, true, false),
            (false, false, false),
            (true, false, true),
        ] {
            let input = MailFrameInput {
                html: html.to_owned(),
                from_addr: Some("anna@example.com".to_owned()),
                sender_domain_verified: verified,
                e2e_encrypted: e2e,
                ..Default::default()
            };
            let (view, cx) = cx.add_window_view(|_, cx| MailFrameView::new(env(), input, cx));
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                assert!(view.remote_banner_visible());
                assert_eq!(view.always_allow_visible(), expected);
            });
            // The rendered banner only offers "Always allow" when the guard
            // holds — never for e2e-encrypted or unverified senders, even
            // though `from_addr` is present in all three cases.
            assert_eq!(
                cx.debug_bounds("always-allow-sender").is_some(),
                expected,
                "verified={verified} e2e={e2e}"
            );
            assert!(cx.debug_bounds("remote-images-banner").is_some());
        }
        // No sender address at all: the button is never rendered.
        let input = MailFrameInput {
            html: html.to_owned(),
            from_addr: None,
            sender_domain_verified: true,
            ..Default::default()
        };
        let (_view, cx) = cx.add_window_view(|_, cx| MailFrameView::new(env(), input, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("remote-images-banner").is_some());
        assert!(cx.debug_bounds("always-allow-sender").is_none());
    }

    #[gpui::test]
    fn mail_frame_view_hides_native_layer_under_overlay(cx: &mut TestAppContext) {
        let input = MailFrameInput {
            html: "<p>Hi</p>".to_owned(),
            config: MailFrameConfig {
                overlay_active: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let (view, cx) = cx.add_window_view(|_, cx| MailFrameView::new(env(), input, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(!view.native_layer_visible()));
        // The host bounds were never rendered, so no stale debug bounds exist.
        assert!(cx.debug_bounds("mail-webview-host").is_none());

        // Lifting the overlay shows the layer again without re-sanitizing.
        cx.update(|_, app| {
            view.update(app, |view, cx| view.set_overlay_active(false, cx));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.native_layer_visible()));
        assert!(cx.debug_bounds("mail-webview-host").is_some());
    }

    #[gpui::test]
    fn mail_frame_view_show_images_reprepares_with_remote_allowed(cx: &mut TestAppContext) {
        let html = "<img src=\"https://images.example/pic.png\" width=\"400\" height=\"300\">";
        let input = MailFrameInput::new(html);
        let (view, cx) = cx.add_window_view(|_, cx| MailFrameView::new(env(), input, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.remote_banner_visible());
            assert_eq!(view.frame().expect("frame").blocked_remote_images, 1);
        });
        cx.update(|_, app| {
            view.update(app, |view, cx| view.set_show_remote(cx));
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(!view.remote_banner_visible());
            let frame = view.frame().expect("frame");
            assert!(frame.remote_allowed);
            assert_eq!(frame.blocked_remote_images, 0);
            assert!(frame.srcdoc.contains("https://images.example/pic.png"));
        });
    }

    #[gpui::test]
    fn mail_frame_view_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::En);
                let input = MailFrameInput {
                    html: "<p>Hi</p><img src=\"https://t.example/a.png\" width=\"400\" height=\"300\">"
                        .to_owned(),
                    quoted_html: Some("<blockquote type=\"cite\">earlier</blockquote>".to_owned()),
                    from_addr: Some("a@example.com".to_owned()),
                    sender_domain_verified: true,
                    ..Default::default()
                };
                let (view, cx) = cx.add_window_view(|_, cx| MailFrameView::new(env, input, cx));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("mail-frame").is_some(),
                    "{theme:?} {mode:?}"
                );
                assert!(cx.debug_bounds("mail-webview-host").is_some());
                view.read_with(cx, |view, _| {
                    // The reading sheet stays light even in dark mode.
                    assert!(
                        view.frame()
                            .expect("frame")
                            .srcdoc
                            .contains("background:#ffffff")
                    );
                });
            }
        }
    }
}
