//! One message of the open thread and the reusable original-mail body.
//!
//! `MessageBox` combines header, security banner, invitation and event
//! suggestion cards, the body (`MailFrameView` for HTML, `PlainTextBody` for text),
//! collapsible quoted text and attachments — no box around it, hairline
//! separation happens in the sheet.

use crate::type_scale::{TypeScale as _, reading_font};
use std::collections::HashMap;
use std::sync::Arc;

use ferripost_core::i18n::StringKey;
use ferripost_security::{InlineImage, ThreatAssessment};
use gpui::prelude::*;
use gpui::{Entity, Window, div, px, rgb};

use crate::calendar_ui::invitation::{
    InvitationCard, InvitationEvent, SuggestionAction, suggestion_card,
};
use crate::calendar_ui::{EventSuggestionView, InvitationView};
use crate::reader::ReaderEnv;
use crate::reader::attachments::{AttachmentInfo, AttachmentSaveState, MessageAttachments};
use crate::reader::header_details::MessageDetails;
use crate::reader::mail_frame_view::{MailFrameInput, MailFrameView};
use crate::reader::message_header::{EncryptionInfo, MessageHeader, Recipient};
use crate::reader::plain_text::PlainTextBody;
use crate::reader::quotes::{split_html_quote, split_text_quote};
use crate::reader::security_banner::MailSecurityBanner;
use crate::reader::webview_bridge::{LinkClickDecision, MailFrameConfig};

/// Events a [`MessageBox`] emits to its parent ([`EmailSheet`]), which
/// aggregates them into [`EmailSheetEvent`] for the shell.
#[derive(Clone, Debug)]
pub enum MessageBoxEvent {
    /// A link was clicked in the HTML frame or the plain-text body; the
    /// decision is the classified outcome (open externally, confirm first).
    LinkClicked(LinkClickDecision),
    /// "Always allow from {sender}" was tapped on the remote-image banner.
    AllowSender(String),
    /// An attachment chip was clicked (open).
    AttachmentOpen(i64),
    /// An attachment Save/Retry button was clicked.
    AttachmentSave(i64),
    /// "Move to junk" was chosen on the security banner.
    MoveToJunk,
    /// Something was chosen on an invitation card.
    Invitation(InvitationEvent),
    /// Something was chosen on an event suggestion.
    Suggestion(i64, SuggestionAction),
}

impl gpui::EventEmitter<MessageBoxEvent> for MessageBox {}

/// Everything a [`MessageBox`] needs, assembled by the composition root.
///
/// The defaults are the safe ones: remote images blocked, tracking parameters
/// stripped, text scale 1.0.
#[derive(Clone, PartialEq)]
pub struct MessageData {
    pub id: i64,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub to: Vec<Recipient>,
    pub cc: Vec<Recipient>,
    pub date: Option<i64>,
    pub body_text: Option<String>,
    pub body_html: Option<String>,
    pub inline_cid_images: Arc<HashMap<String, InlineImage>>,
    pub attachments: Vec<AttachmentInfo>,
    pub encryption: Option<EncryptionInfo>,
    pub threat: Option<ThreatAssessment>,
    /// The message lies in the inbox (the banner offers "Move to junk").
    pub in_inbox: bool,
    pub details: Option<MessageDetails>,
    pub remote_images_allowed: bool,
    pub sender_domain_verified: bool,
    pub e2e_encrypted: bool,
    pub text_scale: f32,
    pub strip_tracking: bool,
    pub overlay_active: bool,
}

impl Default for MessageData {
    fn default() -> Self {
        Self {
            id: 0,
            from_name: None,
            from_addr: None,
            to: Vec::new(),
            cc: Vec::new(),
            date: None,
            body_text: None,
            body_html: None,
            inline_cid_images: Arc::default(),
            attachments: Vec::new(),
            encryption: None,
            threat: None,
            in_inbox: false,
            details: None,
            remote_images_allowed: false,
            sender_domain_verified: false,
            e2e_encrypted: false,
            text_scale: 1.0,
            strip_tracking: true,
            overlay_active: false,
        }
    }
}

impl MessageData {
    /// A minimal plain-text message for tests and fixtures.
    pub fn text(body: impl Into<String>) -> Self {
        Self {
            body_text: Some(body.into()),
            ..Default::default()
        }
    }

    /// A minimal HTML message for tests and fixtures.
    pub fn html(body: impl Into<String>) -> Self {
        Self {
            body_html: Some(body.into()),
            ..Default::default()
        }
    }
}

/// One message of the open thread.
pub struct MessageBox {
    env: ReaderEnv,
    header: Entity<MessageHeader>,
    banner: Entity<MailSecurityBanner>,
    id: i64,
    invitations: Vec<Entity<InvitationCard>>,
    suggestions: Vec<EventSuggestionView>,
    /// Something lies over the whole window, or a card's menu over the mail.
    overlay_active: bool,
    menu_open: bool,
    html_frame: Option<Entity<MailFrameView>>,
    text_body: Option<Entity<PlainTextBody>>,
    /// The expanded quoted text as a linkified `PlainTextBody` (links in
    /// quotes are clickable, like in the main body).
    quoted_body: Option<Entity<PlainTextBody>>,
    show_quote: bool,
    attachments: Entity<MessageAttachments>,
    latest: bool,
}

impl MessageBox {
    pub fn new(env: ReaderEnv, data: MessageData, latest: bool, cx: &mut Context<Self>) -> Self {
        let header = cx.new(|cx| {
            MessageHeader::new(
                env.clone(),
                data.from_name.clone(),
                data.from_addr.clone(),
                data.to.clone(),
                data.cc.clone(),
                data.date,
                data.encryption.clone(),
                data.details.clone(),
                cx,
            )
        });
        let banner = cx
            .new(|cx| MailSecurityBanner::new(env.clone(), data.threat.clone(), data.in_inbox, cx));
        let (html_frame, text_body, quoted_body) = match &data.body_html {
            Some(html) => {
                let (visible, quoted) = split_html_quote(html);
                let input = MailFrameInput {
                    html: visible,
                    quoted_html: quoted,
                    inline_cid_images: data.inline_cid_images.clone(),
                    from_addr: data.from_addr.clone(),
                    sender_domain_verified: data.sender_domain_verified,
                    e2e_encrypted: data.e2e_encrypted,
                    config: MailFrameConfig {
                        remote_allowed: data.remote_images_allowed,
                        text_scale: data.text_scale,
                        strip_tracking: data.strip_tracking,
                        overlay_active: data.overlay_active,
                    },
                };
                (
                    Some(cx.new(|cx| MailFrameView::new(env.clone(), input, cx))),
                    None,
                    None,
                )
            }
            None => {
                let text = data.body_text.clone().unwrap_or_default();
                let (visible, quoted) = split_text_quote(&text);
                let quoted_body = quoted.map(|quoted| {
                    cx.new(|cx| PlainTextBody::new(env.clone(), quoted, data.strip_tracking, cx))
                });
                (
                    None,
                    Some(cx.new(|cx| {
                        PlainTextBody::new(env.clone(), visible, data.strip_tracking, cx)
                    })),
                    quoted_body,
                )
            }
        };
        let attachments =
            cx.new(|cx| MessageAttachments::new(env.clone(), data.attachments.clone(), cx));
        Self {
            env,
            header,
            banner,
            id: data.id,
            invitations: Vec::new(),
            suggestions: Vec::new(),
            overlay_active: data.overlay_active,
            menu_open: false,
            html_frame,
            text_body,
            quoted_body,
            show_quote: false,
            attachments,
            latest,
        }
    }

    /// Wires the child callbacks (link clicks, allow-sender, attachment
    /// open/save) so they emit [`MessageBoxEvent`]. Called by the parent
    /// after construction, once the entity exists.
    pub fn wire_events(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        {
            let weak = weak.clone();
            self.banner.update(cx, |banner, _| {
                banner.set_on_move_to_junk(move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.emit(MessageBoxEvent::MoveToJunk));
                });
            });
        }
        if let Some(frame) = &self.html_frame {
            let weak_link = weak.clone();
            let weak_allow = weak.clone();
            frame.update(cx, |frame, _| {
                frame.set_on_link(move |decision, _, cx| {
                    let _ = weak_link.update(cx, |_, cx| {
                        cx.emit(MessageBoxEvent::LinkClicked(decision.clone()));
                    });
                });
                frame.set_on_allow_sender(move |addr, _, cx| {
                    let _ = weak_allow.update(cx, |_, cx| {
                        cx.emit(MessageBoxEvent::AllowSender(addr.to_owned()));
                    });
                });
            });
        }
        if let Some(body) = &self.text_body {
            let weak = weak.clone();
            body.update(cx, |body, _| {
                body.set_on_link(move |decision, _, cx| {
                    let _ = weak.update(cx, |_, cx| {
                        cx.emit(MessageBoxEvent::LinkClicked(decision.clone()));
                    });
                });
            });
        }
        if let Some(quoted) = &self.quoted_body {
            let weak = weak.clone();
            quoted.update(cx, |body, _| {
                body.set_on_link(move |decision, _, cx| {
                    let _ = weak.update(cx, |_, cx| {
                        cx.emit(MessageBoxEvent::LinkClicked(decision.clone()));
                    });
                });
            });
        }
        {
            let weak_open = weak.clone();
            let weak_save = weak.clone();
            self.attachments.update(cx, |attachments, _| {
                attachments.set_on_open(move |id, _, cx| {
                    let _ = weak_open.update(cx, |_, cx| {
                        cx.emit(MessageBoxEvent::AttachmentOpen(id));
                    });
                });
                attachments.set_on_save(move |id, _, cx| {
                    let _ = weak_save.update(cx, |_, cx| {
                        cx.emit(MessageBoxEvent::AttachmentSave(id));
                    });
                });
            });
        }
    }

    pub fn set_attachment_state(
        &mut self,
        attachment: i64,
        state: AttachmentSaveState,
        cx: &mut Context<Self>,
    ) {
        self.attachments
            .update(cx, |view, cx| view.set_save_state(attachment, state, cx));
    }

    pub fn latest(&self) -> bool {
        self.latest
    }

    pub fn show_quote(&self) -> bool {
        self.show_quote
    }

    pub fn toggle_quote(&mut self, cx: &mut Context<Self>) {
        self.show_quote = !self.show_quote;
        cx.notify();
    }

    /// GPUI overlays call this so native web view layers never punch through.
    pub fn set_overlay_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.overlay_active = active;
        self.cover_frame(cx);
    }

    fn cover_frame(&mut self, cx: &mut Context<Self>) {
        let active = self.overlay_active || self.menu_open;
        if let Some(frame) = &self.html_frame {
            frame.update(cx, |frame, cx| frame.set_overlay_active(active, cx));
        }
        cx.notify();
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    /// Shows invitations and suggestions as they are now. A card that is
    /// already there keeps what the user has open in it.
    pub fn set_cards(
        &mut self,
        invitations: Vec<InvitationView>,
        suggestions: Vec<EventSuggestionView>,
        cx: &mut Context<Self>,
    ) {
        let mut old = std::mem::take(&mut self.invitations);
        for invitation in invitations {
            let known = old
                .iter()
                .position(|card| card.read(cx).invitation_id() == invitation.id);
            let card = match known {
                Some(at) => {
                    let card = old.swap_remove(at);
                    card.update(cx, |card, cx| card.set_invitation(invitation, cx));
                    card
                }
                None => {
                    let env = self.env.clone();
                    let card = cx.new(|cx| InvitationCard::new(env, invitation, cx));
                    cx.subscribe(&card, |this, _, event: &InvitationEvent, cx| {
                        if let InvitationEvent::MenuOpen(open) = event {
                            this.menu_open = *open;
                            this.cover_frame(cx);
                        } else {
                            cx.emit(MessageBoxEvent::Invitation(event.clone()));
                        }
                    })
                    .detach();
                    card
                }
            };
            self.invitations.push(card);
        }
        self.suggestions = suggestions;
        cx.notify();
    }

    pub fn invitation_card(&self, id: i64, cx: &gpui::App) -> Option<Entity<InvitationCard>> {
        self.invitations
            .iter()
            .find(|card| card.read(cx).invitation_id() == id)
            .cloned()
    }

    pub fn suggestion(&self, id: i64) -> Option<&EventSuggestionView> {
        self.suggestions
            .iter()
            .find(|suggestion| suggestion.id == id)
    }

    fn quote_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let label = if self.show_quote {
            self.env.t(StringKey::QuoteHide)
        } else {
            self.env.t(StringKey::QuoteShow)
        };
        div()
            .id("message-quote-toggle")
            .debug_selector(|| "message-quote-toggle".into())
            .cursor_pointer()
            .fs_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(p.text2))
            .hover(|el| el.text_color(rgb(p.text)))
            .border_b_1()
            .border_color(rgb(p.border))
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.toggle_quote(cx)))
            .child(format!("↳ {label}"))
    }
}

impl Render for MessageBox {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let has_quoted_text = self.quoted_body.is_some();
        let show_quote = self.show_quote && has_quoted_text;
        let quoted_body = self.quoted_body.clone();
        let suggestions = self.suggestions.iter().map(|suggestion| {
            let id = suggestion.id;
            suggestion_card(&self.env, suggestion, |action| {
                cx.listener(move |_, _: &gpui::ClickEvent, _, cx| {
                    cx.emit(MessageBoxEvent::Suggestion(id, action));
                })
            })
        });
        let suggestions: Vec<_> = suggestions.collect();

        div()
            .debug_selector(|| "message-box".into())
            .flex()
            .flex_col()
            .pt(px(20.))
            .pb(px(12.))
            .child(self.header.clone())
            .child(div().h(px(14.)))
            .child(self.banner.clone())
            .children(self.invitations.iter().cloned())
            .children(suggestions)
            .when_some(self.html_frame.clone(), |el, frame| el.child(frame))
            .when_some(self.text_body.clone(), |el, body| {
                el.child(
                    div()
                        .fs_base()
                        .line_height(gpui::relative(1.7))
                        .font_family(reading_font(self.env.theme))
                        .child(body),
                )
            })
            .child(self.attachments.clone())
            .when(has_quoted_text, |el| {
                el.child(div().flex().mt(px(10.)).child(self.quote_toggle(cx)))
            })
            .when(show_quote, move |el| {
                el.when_some(quoted_body, |el, quoted| {
                    el.child(
                        div()
                            .debug_selector(|| "message-quoted-text".into())
                            .mt(px(8.))
                            .fs_sm()
                            .line_height(gpui::relative(1.6))
                            .text_color(rgb(p.text2))
                            .child(quoted),
                    )
                })
            })
    }
}

/// The full text of a source mail, in the same secure frame as in the inbox
/// (ref: `OriginalMailBody`). Used by the waiting and task sheets.
pub struct OriginalMailBody {
    env: ReaderEnv,
    loading: bool,
    frame: Option<Entity<MailFrameView>>,
    text: Option<Entity<PlainTextBody>>,
    on_link: Option<crate::reader::LinkHandler>,
}

impl OriginalMailBody {
    pub fn new(
        env: ReaderEnv,
        source: Option<&MessageData>,
        loading: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut frame = None;
        let mut text = None;
        if !loading && let Some(source) = source {
            if let Some(html) = &source.body_html {
                let input = MailFrameInput {
                    html: html.clone(),
                    quoted_html: None,
                    inline_cid_images: source.inline_cid_images.clone(),
                    from_addr: source.from_addr.clone(),
                    sender_domain_verified: source.sender_domain_verified,
                    e2e_encrypted: source.e2e_encrypted,
                    config: MailFrameConfig {
                        remote_allowed: source.remote_images_allowed,
                        text_scale: source.text_scale,
                        strip_tracking: source.strip_tracking,
                        overlay_active: source.overlay_active,
                    },
                };
                frame = Some(cx.new(|cx| MailFrameView::new(env.clone(), input, cx)));
            } else if let Some(body) = &source.body_text
                && !body.trim().is_empty()
            {
                text = Some(cx.new(|cx| {
                    PlainTextBody::new(env.clone(), body.clone(), source.strip_tracking, cx)
                }));
            }
        }
        Self {
            env,
            loading,
            frame,
            text,
            on_link: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.frame.is_none() && self.text.is_none()
    }

    /// Wires the link callbacks of the inner frame/body to `handler`. Called
    /// by the parent after construction.
    pub fn wire_link_handler(
        &mut self,
        handler: crate::reader::LinkHandler,
        cx: &mut Context<Self>,
    ) {
        self.on_link = Some(handler);
        let on_link = self.on_link.clone();
        if let Some(frame) = &self.frame {
            let on_link = on_link.clone();
            frame.update(cx, |frame, _| {
                frame.set_on_link(move |decision, window, cx| {
                    if let Some(handler) = &on_link {
                        handler(decision, window, cx);
                    }
                });
            });
        }
        if let Some(text) = &self.text {
            let on_link = on_link.clone();
            text.update(cx, |text, _| {
                text.set_on_link(move |decision, window, cx| {
                    if let Some(handler) = &on_link {
                        handler(decision, window, cx);
                    }
                });
            });
        }
    }
}

impl Render for OriginalMailBody {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let loading = self.loading;
        let empty = self.is_empty();
        div()
            .debug_selector(|| "original-mail-body".into())
            .flex()
            .flex_col()
            .when(loading, |el| {
                el.child(
                    div()
                        .debug_selector(|| "original-mail-loading".into())
                        .italic()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::OriginalMailLoading)),
                )
            })
            .when(!loading && empty, |el| {
                el.child(
                    div()
                        .debug_selector(|| "original-mail-unavailable".into())
                        .italic()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::OriginalMailUnavailable)),
                )
            })
            .when_some(self.frame.clone(), |el, frame| el.child(frame))
            .when_some(self.text.clone(), |el, text| el.child(text))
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
    fn message_box_renders_text_mail_with_collapsible_quote(cx: &mut TestAppContext) {
        let mut data = MessageData::text("Thanks!\n\nOn Mon wrote Anna:\n> hi\n> there");
        data.from_name = Some("Anna".to_owned());
        data.from_addr = Some("anna@example.com".to_owned());
        data.to = vec![Recipient::new("me@example.com")];
        let (view, cx) = cx.add_window_view(|_, cx| MessageBox::new(env(), data, true, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-box").is_some());
        assert!(cx.debug_bounds("message-header").is_some());
        assert!(cx.debug_bounds("plain-text-body").is_some());
        assert!(cx.debug_bounds("message-quote-toggle").is_some());
        assert!(cx.debug_bounds("message-quoted-text").is_none());
        view.read_with(cx, |view, _| {
            assert!(view.latest());
            assert!(!view.show_quote());
        });
        cx.update(|_, app| {
            view.update(app, |view, cx| view.toggle_quote(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-quoted-text").is_some());
    }

    #[gpui::test]
    fn message_box_renders_html_mail_with_frame(cx: &mut TestAppContext) {
        let mut data = MessageData::html(
            "<p>Hi</p><div class=\"gmail_quote\"><blockquote>earlier</blockquote></div>",
        );
        data.from_addr = Some("anna@example.com".to_owned());
        let (view, cx) = cx.add_window_view(|_, cx| MessageBox::new(env(), data, false, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-box").is_some());
        assert!(cx.debug_bounds("mail-frame").is_some());
        assert!(cx.debug_bounds("mail-webview-host").is_some());
        assert!(cx.debug_bounds("quote-toggle").is_some());
        view.read_with(cx, |view, _| assert!(!view.latest()));
    }

    #[gpui::test]
    fn original_mail_body_shows_loading_unavailable_and_content(cx: &mut TestAppContext) {
        // Loading.
        let (view, cx) = cx.add_window_view(|_, cx| OriginalMailBody::new(env(), None, true, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("original-mail-loading").is_some());
        view.read_with(cx, |view, _| assert!(view.is_empty()));

        // Unavailable.
        let (_view, cx) = cx.add_window_view(|_, cx| OriginalMailBody::new(env(), None, false, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("original-mail-unavailable").is_some());

        // Content (plain text).
        let data = MessageData::text("the original mail");
        let (view, cx) =
            cx.add_window_view(|_, cx| OriginalMailBody::new(env(), Some(&data), false, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("plain-text-body").is_some());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));
    }

    #[gpui::test]
    fn message_box_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let mut data = MessageData::text("Hallo\n\nAm Montag schrieb Anna:\n> hi");
                data.from_name = Some("Anna".to_owned());
                data.attachments = vec![AttachmentInfo {
                    id: 1,
                    filename: Some("foto.jpg".to_owned()),
                    mime_type: Some("image/jpeg".to_owned()),
                    size: Some(2048),
                }];
                let (view, cx) = cx.add_window_view(|_, cx| MessageBox::new(env, data, true, cx));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("message-box").is_some(),
                    "{theme:?} {mode:?}"
                );
                assert!(cx.debug_bounds("message-attachments").is_some());
                view.read_with(cx, |view, _| assert!(view.latest()));
            }
        }
    }
}
