//! Message header.
//!
//! Who wrote, to whom, and when — readable at a glance: a deterministic 40px
//! HSL initial avatar, sender name/address, recipient summary, localized
//! timestamp, the `EncryptionStatus` pill (PGP / S/MIME / post-quantum
//! indicator / signature verdict) and the expandable details panel.

use crate::icons::{IconKind, turned_icon};
use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;
use ferripost_core::i18n::{StringKey, format_message_time};
use gpui::prelude::*;
use gpui::{App, FontWeight, Hsla, Window, div, hsla, px, rgb};

use crate::overlays::unsubscribe_dialog::day_of;
use crate::reader::header_details::{Fold, MessageDetails, render_details_panel};
use crate::reader::{ReaderEnv, WindowHandler};

/// One recipient (name optional, address always present).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipient {
    pub name: Option<String>,
    pub address: String,
}

impl Recipient {
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            name: None,
            address: address.into(),
        }
    }

    pub fn named(name: impl Into<String>, address: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            address: address.into(),
        }
    }

    /// The display name: trimmed name when present, else the address.
    pub fn display(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.address)
    }
}

/// Hues that stay clear and calm at avatar lightness (no olive or mustard).
const AVATAR_HUES: [u32; 12] = [212, 236, 262, 290, 322, 350, 8, 24, 160, 184, 140, 200];

/// Stable hue per sender, so the same person keeps the same colour. Ports
/// `avatarHue`: FNV-style `hash * 31 + code` over the lowercased key's UTF-16
/// code units, wrapping at 32 bits like the renderer's `>>> 0`.
pub fn avatar_hue(key: &str) -> u32 {
    let mut hash: u32 = 0;
    for unit in key.to_lowercase().encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(unit));
    }
    AVATAR_HUES[(hash % AVATAR_HUES.len() as u32) as usize]
}

/// First letter of the name (or address), skipping quotes and symbols.
pub fn avatar_initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphabetic() || c.is_numeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_owned())
}

/// The avatar background: `hsl(hue, var(--avatar-sat), 30%)` — saturation is
/// 26% in the Paper theme, 52% otherwise; white text keeps ≥ 4.5:1 contrast.
pub fn avatar_color(env: &ReaderEnv, hue: u32) -> Hsla {
    hsla(hue as f32 / 360.0, env.avatar_saturation(), 0.30, 1.0)
}

/// At most this many names per recipient line; the rest becomes "+n".
const SHOWN_RECIPIENTS: usize = 3;

/// "Anna, Ben, Clara +2" — the renderer's `recipientLine`.
pub fn recipient_line(list: &[Recipient]) -> String {
    let shown: Vec<&str> = list
        .iter()
        .take(SHOWN_RECIPIENTS)
        .map(Recipient::display)
        .collect();
    let more = list.len().saturating_sub(SHOWN_RECIPIENTS);
    if more > 0 {
        format!("{} +{more}", shown.join(", "))
    } else {
        shown.join(", ")
    }
}

/// The crypto format of a message (ref: `MessageSecurityInfo.format`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CryptoFormat {
    PgpMime,
    Inline,
    Smime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecryptionState {
    None,
    Ok,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureState {
    None,
    Valid,
    Invalid,
    UnknownKey,
    Mismatch,
}

/// OpenPGP / S/MIME state of a message (ref: `MessageSecurityInfo`).
#[derive(Clone, Debug, PartialEq)]
pub struct EncryptionInfo {
    pub format: CryptoFormat,
    pub encrypted: bool,
    pub decryption: DecryptionState,
    pub signature: SignatureState,
    pub signer_fingerprint: Option<String>,
    pub signer_address: Option<String>,
    /// Post-quantum hybrid subkey (RFC 9980 ML-KEM-768 + X25519).
    pub pq: bool,
}

/// How calmly the status pill presents itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusTone {
    Ok,
    Info,
    Alert,
}

/// One status line: tone, title key and optional note key (ref: `Status`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EncryptionStatusLine {
    pub tone: StatusTone,
    pub title: StringKey,
    pub note: Option<StringKey>,
}

/// OpenPGP verdict → what the mail view shows (port of `encryptionStatus`).
pub fn encryption_status(security: &EncryptionInfo) -> Option<EncryptionStatusLine> {
    if security.format == CryptoFormat::Smime {
        return smime_status(security);
    }
    if security.decryption == DecryptionState::Failed {
        return Some(EncryptionStatusLine {
            tone: StatusTone::Alert,
            title: StringKey::PgpFailed,
            note: Some(StringKey::PgpFailedNote),
        });
    }
    let line = |tone, title, note| Some(EncryptionStatusLine { tone, title, note });
    match security.signature {
        SignatureState::Invalid => line(StatusTone::Alert, StringKey::PgpInvalid, None),
        SignatureState::Mismatch => line(StatusTone::Alert, StringKey::PgpMismatch, None),
        SignatureState::Valid => line(
            StatusTone::Ok,
            if security.encrypted {
                StringKey::PgpEncryptedSigned
            } else {
                StringKey::PgpSigned
            },
            Some(StringKey::PgpKeyNote),
        ),
        SignatureState::UnknownKey => {
            if security.encrypted {
                line(
                    StatusTone::Ok,
                    StringKey::PgpEncrypted,
                    Some(StringKey::PgpUnknownKeyNote),
                )
            } else {
                line(
                    StatusTone::Info,
                    StringKey::PgpUnknownKey,
                    Some(StringKey::PgpUnknownKeyNote),
                )
            }
        }
        SignatureState::None => {
            if security.encrypted {
                line(
                    StatusTone::Ok,
                    StringKey::PgpEncrypted,
                    Some(StringKey::PgpUnsignedNote),
                )
            } else {
                None
            }
        }
    }
}

/// S/MIME: same tones, own wording (certificates and issuers, not keys).
fn smime_status(security: &EncryptionInfo) -> Option<EncryptionStatusLine> {
    if security.decryption == DecryptionState::Failed {
        return Some(EncryptionStatusLine {
            tone: StatusTone::Info,
            title: StringKey::SmimeEncrypted,
            note: Some(StringKey::SmimeEncryptedNote),
        });
    }
    let line = |tone, title, note| Some(EncryptionStatusLine { tone, title, note });
    match security.signature {
        SignatureState::Invalid => line(StatusTone::Alert, StringKey::PgpInvalid, None),
        SignatureState::Mismatch => line(StatusTone::Alert, StringKey::PgpMismatch, None),
        SignatureState::Valid => line(
            StatusTone::Ok,
            if security.encrypted {
                StringKey::PgpEncryptedSigned
            } else {
                StringKey::PgpSigned
            },
            Some(StringKey::SmimeCertNote),
        ),
        SignatureState::UnknownKey => {
            if security.encrypted {
                line(
                    StatusTone::Ok,
                    StringKey::PgpEncrypted,
                    Some(StringKey::SmimeUntrustedNote),
                )
            } else {
                line(
                    StatusTone::Info,
                    StringKey::SmimeUntrusted,
                    Some(StringKey::SmimeUntrustedNote),
                )
            }
        }
        SignatureState::None => {
            if security.encrypted {
                line(
                    StatusTone::Ok,
                    StringKey::PgpEncrypted,
                    Some(StringKey::PgpUnsignedNote),
                )
            } else {
                None
            }
        }
    }
}

/// "1234 5678 9ABC DEF0" — the last 16 hex digits, the part people compare.
pub fn short_fingerprint(fpr: Option<&str>) -> String {
    let Some(fpr) = fpr else {
        return String::new();
    };
    let chars: Vec<char> = fpr.chars().collect();
    let tail = &chars[chars.len().saturating_sub(16)..];
    tail.chunks(4)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether the user still gets the newsletter that a mail belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NewsletterState {
    Subscribed,
    /// Left at this time (ms).
    Left(i64),
}

/// The header of one message. Owns the details-panel toggle so the panel
/// always travels with its header.
pub struct MessageHeader {
    env: ReaderEnv,
    from_name: Option<String>,
    from_addr: Option<String>,
    to: Vec<Recipient>,
    cc: Vec<Recipient>,
    date: Option<i64>,
    encryption: Option<EncryptionInfo>,
    details: Option<MessageDetails>,
    details_open: bool,
    /// The unfolded parts of the details.
    folds: Vec<Fold>,
    /// Set when the mail can be unsubscribed from, with what a click does.
    newsletter: Option<(NewsletterState, WindowHandler)>,
}

impl MessageHeader {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        env: ReaderEnv,
        from_name: Option<String>,
        from_addr: Option<String>,
        to: Vec<Recipient>,
        cc: Vec<Recipient>,
        date: Option<i64>,
        encryption: Option<EncryptionInfo>,
        details: Option<MessageDetails>,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            env,
            from_name,
            from_addr,
            to,
            cc,
            date,
            encryption,
            details,
            details_open: false,
            folds: Vec::new(),
            newsletter: None,
        }
    }

    /// Offers to leave the newsletter that the mail belongs to.
    pub fn set_newsletter(
        &mut self,
        state: NewsletterState,
        on_unsubscribe: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        self.newsletter = Some((state, std::rc::Rc::new(on_unsubscribe)));
    }

    fn unsubscribe_button(&self) -> Option<impl IntoElement + use<>> {
        let (state, on_click) = self.newsletter.as_ref()?;
        let on_click = on_click.clone();
        let look = Look::new(self.env.theme, self.env.palette());
        let label = match state {
            NewsletterState::Subscribed => self.env.t(StringKey::MailUnsubscribe).to_owned(),
            NewsletterState::Left(at) => {
                let day = day_of(self.env.lang, *at);
                self.env.fmt(StringKey::MailUnsubscribed, &[("date", &day)])
            }
        };
        let button = look
            .text_button("message-unsubscribe", &label)
            .underline()
            .on_click(move |_, window, cx| on_click(window, cx));
        Some(button)
    }

    pub fn details_open(&self) -> bool {
        self.details_open
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.details_open = !self.details_open;
        cx.notify();
    }

    pub(super) fn toggle_fold(&mut self, part: Fold, cx: &mut Context<Self>) {
        match self.folds.iter().position(|open| *open == part) {
            Some(at) => drop(self.folds.remove(at)),
            None => self.folds.push(part),
        }
        cx.notify();
    }

    /// The display name: trimmed sender name, else the address, else "?".
    pub fn display_name(&self) -> String {
        let name = self
            .from_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        match (name, self.from_addr.as_deref()) {
            (Some(name), _) => name.to_owned(),
            (None, Some(addr)) => addr.to_owned(),
            (None, None) => "?".to_owned(),
        }
    }

    fn encryption_pill(&self) -> Option<impl IntoElement> {
        let security = self.encryption.as_ref()?;
        let status = encryption_status(security)?;
        let p = self.env.palette();
        let addr = security.signer_address.as_deref().unwrap_or("?");
        let title = self.env.fmt(status.title, &[("addr", addr)]);
        let title = if security.pq {
            format!("{title} · {}", self.env.t(StringKey::PgpPqBadge))
        } else {
            title
        };
        let note = status.note.map(|key| {
            let fpr = short_fingerprint(security.signer_fingerprint.as_deref());
            self.env.fmt(key, &[("fpr", &fpr)])
        });
        let tone_color = match status.tone {
            StatusTone::Alert => rgb(p.accent),
            StatusTone::Ok => rgb(p.text),
            StatusTone::Info => rgb(p.text2),
        };
        let alert = status.tone == StatusTone::Alert;
        Some(
            div()
                .debug_selector(|| "encryption-status".into())
                .flex()
                .border_1()
                .border_color(rgb(if alert { p.accent } else { p.border }))
                .bg(rgb(p.raised))
                .child(div().w(px(3.)).bg(tone_color))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .px(px(14.))
                        .py(px(8.))
                        .child(
                            div()
                                .fs_sm()
                                .text_color(rgb(p.text))
                                .font_weight(if alert {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .child(title),
                        )
                        .when_some(note, |el, note| {
                            el.child(div().fs_xs().text_color(rgb(p.text3)).child(note))
                        }),
                ),
        )
    }
}

impl Render for MessageHeader {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let name = self.display_name();
        let show_address = self.from_addr.as_deref().is_some_and(|addr| addr != name);
        let hue = avatar_hue(self.from_addr.as_deref().unwrap_or(&name));
        let initial = avatar_initial(&name);
        let time = format_message_time(self.env.lang, self.date, self.env.now);
        let details_label = if self.details_open {
            self.env.t(StringKey::MailDetailsHide)
        } else {
            self.env.t(StringKey::MailDetailsShow)
        };
        let recipients = [
            (StringKey::MailHeadTo, &self.to),
            (StringKey::MailHeadCc, &self.cc),
        ]
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(label, list)| {
            div()
                .flex()
                .gap(px(5.))
                .fs_sm()
                .text_color(rgb(p.text2))
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(label)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(one_line(recipient_line(list))),
                )
        });
        let pill = self.encryption_pill();
        let details = self.details.as_ref().filter(|_| self.details_open);
        let details =
            details.map(|details| render_details_panel(&self.env, details, &self.folds, cx));

        div()
            .debug_selector(|| "message-header".into())
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .debug_selector(|| "msg-avatar".into())
                            .flex_none()
                            .size(px(40.))
                            .rounded_full()
                            .bg(avatar_color(&self.env, hue))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(0xffffff))
                            .font_weight(FontWeight::SEMIBOLD)
                            .fs_lg()
                            .line_height(gpui::relative(1.))
                            .child(initial),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pt(px(1.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_baseline()
                                    .gap_x(px(8.))
                                    .line_height(gpui::relative(1.4))
                                    .child(
                                        div()
                                            .fs_md()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(p.text))
                                            .child(name.clone()),
                                    )
                                    .when(show_address, |el| {
                                        el.child(
                                            div().min_w_0().fs_sm().text_color(rgb(p.text2)).child(
                                                one_line(
                                                    self.from_addr.clone().unwrap_or_default(),
                                                ),
                                            ),
                                        )
                                    })
                                    .children(self.unsubscribe_button()),
                            )
                            .children(recipients),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(2.))
                            .child(
                                div()
                                    .fs_sm()
                                    .line_height(gpui::relative(1.6))
                                    .text_color(rgb(p.text2))
                                    .child(time),
                            )
                            .child(
                                div()
                                    .id("message-details-toggle")
                                    .debug_selector(|| "message-details-toggle".into())
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .min_h(px(24.))
                                    .px(px(4.))
                                    .rounded(Look::new(self.env.theme, p).control())
                                    .cursor_pointer()
                                    .fs_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text2))
                                    .hover(|el| el.bg(rgb(p.hover)).text_color(rgb(p.text)))
                                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                        this.toggle_details(cx)
                                    }))
                                    .child(details_label)
                                    .child(turned_icon(
                                        IconKind::Down,
                                        14.,
                                        1.75,
                                        rgb(p.text2),
                                        if self.details_open { 0.5 } else { 0. },
                                    )),
                            ),
                    ),
            )
            .children(details)
            .when_some(pill, |el, pill| el.child(div().pt(px(14.)).child(pill)))
    }
}

#[cfg(test)]
mod tests;
