//! Message header.
//!
//! Who wrote, to whom, and when — readable at a glance: a deterministic 40px
//! HSL initial avatar, sender name/address, recipient summary, localized
//! timestamp, the `EncryptionStatus` pill (PGP / S/MIME / post-quantum
//! indicator / signature verdict) and the expandable details panel.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{StringKey, format_message_time};
use gpui::prelude::*;
use gpui::{FontWeight, Hsla, Window, div, hsla, px, rgb};

use crate::reader::ReaderEnv;
use crate::reader::header_details::{MessageDetails, render_details_panel};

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
        }
    }

    pub fn details_open(&self) -> bool {
        self.details_open
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.details_open = !self.details_open;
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
            StatusTone::Info => rgb(p.text3),
        };
        let alert = status.tone == StatusTone::Alert;
        Some(
            div()
                .debug_selector(|| "encryption-status".into())
                .flex()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.raised))
                .overflow_hidden()
                .child(div().w(px(3.)).bg(tone_color))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_3()
                        .py_2()
                        .child(
                            div()
                                .fs_md()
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
        let chevron = if self.details_open { "▴" } else { "▾" };
        let to_line = recipient_line(&self.to);
        let cc_line = recipient_line(&self.cc);
        let has_to = !self.to.is_empty();
        let has_cc = !self.cc.is_empty();
        let pill = self.encryption_pill();
        let details_open = self.details_open;
        let details = self.details.clone();
        let env = self.env.clone();

        div()
            .debug_selector(|| "message-header".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .debug_selector(|| "msg-avatar".into())
                            .flex_none()
                            .w(px(40.))
                            .h(px(40.))
                            .rounded_full()
                            .bg(avatar_color(&self.env, hue))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(0xffffff))
                            .font_weight(FontWeight::SEMIBOLD)
                            .fs_lg()
                            .child(initial),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(p.text))
                                            .child(name.clone()),
                                    )
                                    .when(show_address, |el| {
                                        el.child(
                                            div()
                                                .fs_md()
                                                .text_color(rgb(p.text3))
                                                .child(self.from_addr.clone().unwrap_or_default()),
                                        )
                                    }),
                            )
                            .when(has_to, |el| {
                                el.child(div().fs_md().text_color(rgb(p.text3)).child(format!(
                                    "{} {to_line}",
                                    self.env.t(StringKey::MailHeadTo)
                                )))
                            })
                            .when(has_cc, |el| {
                                el.child(div().fs_md().text_color(rgb(p.text3)).child(format!(
                                    "{} {cc_line}",
                                    self.env.t(StringKey::MailHeadCc)
                                )))
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_1()
                            .child(div().fs_md().text_color(rgb(p.text3)).child(time))
                            .child(
                                div()
                                    .id("message-details-toggle")
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .fs_md()
                                    .text_color(rgb(p.accent))
                                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                        this.toggle_details(cx)
                                    }))
                                    .child(format!("{details_label} {chevron}")),
                            ),
                    ),
            )
            .when_some(pill, |el, pill| el.child(pill))
            .when(details_open, move |el| {
                el.when_some(details, move |el, details| {
                    el.child(render_details_panel(&env, &details))
                })
            })
    }
}

#[cfg(test)]
mod tests;
