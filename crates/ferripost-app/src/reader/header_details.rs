//! Expandable message header details panel.
//!
//! From/Sender/To/Cc/Bcc/Reply-To/Subject/Date/Received/Size/Message-ID, the
//! SPF/DKIM/DMARC authentication signals, the technical delivery headers
//! (Mailed-By/Signed-By/Reported-By/Return-Path/Delivered-To), the expandable
//! Received hops and spam-filter headers, and the raw headers — technical
//! evidence, clearly labelled as such, never a trust guarantee. Loading and
//! unavailable states cover the server-fetched technical headers.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::{StringKey, format_message_time};
use ferripost_security::AuthResult;
use gpui::prelude::*;
use gpui::{FontWeight, div, px, rgb};

use crate::reader::ReaderEnv;
use crate::reader::attachments::format_attachment_size;
use crate::reader::message_header::Recipient;
use crate::theme::Palette;

/// The loading state of the server-fetched technical headers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DetailsLoadState {
    /// Technical headers are being fetched from the mail server.
    Loading,
    /// Technical headers are available.
    #[default]
    Loaded,
    /// Technical headers could not be fetched; the locally cached basic
    /// sender/recipient data remains visible.
    Unavailable,
}

/// The technical details behind a message header.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageDetails {
    pub from: Vec<Recipient>,
    /// The `Sender:` header when it differs from `From:`.
    pub sender: Vec<Recipient>,
    pub to: Vec<Recipient>,
    pub cc: Vec<Recipient>,
    pub bcc: Vec<Recipient>,
    pub reply_to: Vec<Recipient>,
    pub subject: Option<String>,
    pub date: Option<i64>,
    /// When the server received the message (differs from the sent date).
    pub received_at: Option<i64>,
    /// Raw message size in bytes.
    pub size: Option<i64>,
    pub message_id: Option<String>,
    pub spf: AuthResult,
    pub dkim: AuthResult,
    pub dmarc: AuthResult,
    /// The reply address uses a different domain than the visible sender.
    pub reply_mismatch: bool,
    /// `Mailed-By` / `Signed-By` / `Reported-By` authentication details.
    pub mailed_by: Option<String>,
    pub signed_by: Option<String>,
    pub reported_by: Option<String>,
    pub return_path: Option<String>,
    pub delivered_to: Vec<String>,
    /// The `Received:` hops, newest first (expandable in the panel).
    pub received: Vec<String>,
    /// Spam-filter headers as (name, value) pairs.
    pub spam_headers: Vec<(String, String)>,
    /// Raw headers as (name, value) pairs, capped by the caller.
    pub raw_headers: Vec<(String, String)>,
    /// The raw header display was capped (512 KB in the renderer).
    pub raw_headers_truncated: bool,
    /// Loading state of the server-fetched technical headers.
    pub load_state: DetailsLoadState,
}

fn auth_label(env: &ReaderEnv, result: AuthResult) -> &'static str {
    match result {
        AuthResult::Pass => env.t(StringKey::MailDetailsAuthPass),
        AuthResult::Fail => env.t(StringKey::MailDetailsAuthFail),
        AuthResult::Softfail => env.t(StringKey::MailDetailsAuthSoftfail),
        AuthResult::None => env.t(StringKey::MailDetailsAuthNone),
    }
}

fn auth_color(p: &Palette, result: AuthResult) -> gpui::Rgba {
    match result {
        AuthResult::Pass => rgb(p.success),
        AuthResult::Fail | AuthResult::Softfail => rgb(p.danger),
        AuthResult::None => rgb(p.text3),
    }
}

/// "Anna ‹anna@example.com›, ben@example.com" — the renderer's AddressList.
fn address_list(list: &[Recipient]) -> String {
    if list.is_empty() {
        return "—".to_owned();
    }
    list.iter()
        .map(|recipient| match recipient.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => format!("{name} ‹{}›", recipient.address),
            _ => recipient.address.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn detail_row(p: &Palette, label: &'static str, value: String) -> impl IntoElement {
    detail_row_mono(p, label, value, false)
}

fn detail_row_mono(
    p: &Palette,
    label: &'static str,
    value: String,
    mono: bool,
) -> impl IntoElement {
    div()
        .flex()
        .gap_3()
        .py_0p5()
        .child(
            div()
                .w(px(110.))
                .flex_none()
                .fs_md()
                .text_color(rgb(p.text3))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .fs_md()
                .text_color(rgb(p.text))
                .when(mono, |el| el.font_family(crate::type_scale::CODE_FONT))
                .child(value),
        )
}

/// Whether the sender list differs from the from list (case-insensitive on
/// the address), like the renderer's `sameRecipients`.
fn recipients_differ(a: &[Recipient], b: &[Recipient]) -> bool {
    a.len() != b.len()
        || !a
            .iter()
            .zip(b.iter())
            .all(|(x, y)| x.address.eq_ignore_ascii_case(&y.address))
}

/// Renders the details panel. Pure rendering — the toggle state lives in
/// [`crate::reader::MessageHeader`].
pub fn render_details_panel(env: &ReaderEnv, details: &MessageDetails) -> impl IntoElement {
    let p = env.palette();
    let sent = format_message_time(env.lang, details.date, env.now);
    let received_at = details
        .received_at
        .map(|ts| format_message_time(env.lang, Some(ts), env.now));
    let size = details
        .size
        .and_then(|s| format_attachment_size(Some(s), env.lang))
        .unwrap_or_else(|| "—".to_owned());
    let auth = [
        ("SPF", details.spf),
        ("DKIM", details.dkim),
        ("DMARC", details.dmarc),
    ];
    let has_cc = !details.cc.is_empty();
    let has_bcc = !details.bcc.is_empty();
    let has_reply_to = !details.reply_to.is_empty();
    let sender_differs =
        !details.sender.is_empty() && recipients_differ(&details.sender, &details.from);
    let reply_differs =
        !details.reply_to.is_empty() && recipients_differ(&details.reply_to, &details.from);
    let cc = address_list(&details.cc);
    let bcc = address_list(&details.bcc);
    let reply_to = address_list(&details.reply_to);
    let sender = address_list(&details.sender);
    let message_id = details.message_id.clone();
    let subject = details.subject.clone();
    let raw_headers = details.raw_headers.clone();
    let raw_truncated = details.raw_headers_truncated;
    let from = address_list(&details.from);
    let to = address_list(&details.to);
    let mailed_by = details.mailed_by.clone();
    let signed_by = details.signed_by.clone();
    let reported_by = details.reported_by.clone();
    let return_path = details.return_path.clone();
    let delivered_to = details.delivered_to.clone();
    let received = details.received.clone();
    let spam_headers = details.spam_headers.clone();
    let reply_mismatch = details.reply_mismatch;
    let load_state = details.load_state;

    div()
        .debug_selector(|| "message-details-panel".into())
        .flex()
        .flex_col()
        .gap_1()
        .mt_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        // ── Identity ──
        .child(detail_row(p, env.t(StringKey::MailDetailsFrom), from))
        .when(sender_differs, |el| {
            el.child(detail_row(p, env.t(StringKey::MailDetailsSender), sender))
        })
        .child(detail_row(p, env.t(StringKey::MailDetailsTo), to))
        .when(has_cc, |el| {
            el.child(detail_row(p, env.t(StringKey::MailDetailsCc), cc))
        })
        .when(has_bcc, |el| {
            el.child(detail_row(p, env.t(StringKey::MailDetailsBcc), bcc))
        })
        .when(reply_differs || has_reply_to, |el| {
            el.child(detail_row(
                p,
                env.t(StringKey::MailDetailsReplyTo),
                reply_to,
            ))
        })
        // ── Facts ──
        .when_some(subject, |el, subject| {
            el.child(detail_row(p, env.t(StringKey::MailDetailsSubject), subject))
        })
        .child(detail_row(p, env.t(StringKey::MailDetailsSent), sent))
        .when_some(received_at, |el, received| {
            el.child(detail_row(
                p,
                env.t(StringKey::MailDetailsReceived),
                received,
            ))
        })
        .child(detail_row(p, env.t(StringKey::MailDetailsSize), size))
        .when_some(message_id, |el, id| {
            el.child(detail_row_mono(
                p,
                env.t(StringKey::MailDetailsMessageId),
                id,
                true,
            ))
        })
        // ── Security / authentication ──
        .child(
            div()
                .mt_2()
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text3))
                .child(env.t(StringKey::MailDetailsSecurity)),
        )
        .child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(env.t(StringKey::MailDetailsSecurityNote)),
        )
        .when(load_state == DetailsLoadState::Loading, |el| {
            el.child(
                div()
                    .debug_selector(|| "message-details-loading".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .mt_1()
                    .child(
                        div()
                            .italic()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::MailDetailsLoading)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "message-details-skeleton".into())
                            .flex()
                            .gap_2()
                            .children((0..3).map(|_| {
                                div().h(px(10.)).w(px(80.)).rounded_md().bg(rgb(p.hover))
                            })),
                    ),
            )
        })
        .when(load_state == DetailsLoadState::Unavailable, |el| {
            el.child(
                div()
                    .debug_selector(|| "message-details-unavailable".into())
                    .mt_1()
                    .italic()
                    .fs_xs()
                    .text_color(rgb(p.text3))
                    .child(env.t(StringKey::MailDetailsUnavailable)),
            )
        })
        .when(load_state == DetailsLoadState::Loaded, |el| {
            el.child(
                div()
                    .flex()
                    .gap_3()
                    .children(auth.iter().map(|(protocol, result)| {
                        div()
                            .fs_xs()
                            .text_color(auth_color(p, *result))
                            .child(format!("{protocol} {}", auth_label(env, *result)))
                    })),
            )
            .when(reply_mismatch, |el| {
                el.child(
                    div()
                        .debug_selector(|| "message-details-reply-mismatch".into())
                        .mt_1()
                        .fs_xs()
                        .text_color(rgb(p.warning))
                        .child(format!("↳ {}", env.t(StringKey::MailDetailsReplyMismatch))),
                )
            })
            // ── Technical delivery headers ──
            .when_some(mailed_by, |el, v| {
                el.child(detail_row_mono(
                    p,
                    env.t(StringKey::MailDetailsMailedBy),
                    v,
                    true,
                ))
            })
            .when_some(signed_by, |el, v| {
                el.child(detail_row_mono(
                    p,
                    env.t(StringKey::MailDetailsSignedBy),
                    v,
                    true,
                ))
            })
            .when_some(reported_by, |el, v| {
                el.child(detail_row_mono(
                    p,
                    env.t(StringKey::MailDetailsReportedBy),
                    v,
                    true,
                ))
            })
            .when_some(return_path, |el, v| {
                el.child(detail_row_mono(
                    p,
                    env.t(StringKey::MailDetailsReturnPath),
                    v,
                    true,
                ))
            })
            .when(!delivered_to.is_empty(), |el| {
                el.child(detail_row_mono(
                    p,
                    env.t(StringKey::MailDetailsDeliveredTo),
                    delivered_to.join(" · "),
                    true,
                ))
            })
            // ── Received hops (expandable) ──
            .when(!received.is_empty(), |el| {
                let n = received.len().to_string();
                el.child(
                    div()
                        .debug_selector(|| "message-details-received".into())
                        .mt_1()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .fs_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(env.fmt(StringKey::MailDetailsReceivedPath, &[("n", &n)])),
                        )
                        .children(received.iter().map(|hop| {
                            div()
                                .fs_xs()
                                .text_color(rgb(p.text2))
                                .font_family(crate::type_scale::CODE_FONT)
                                .child(hop.clone())
                        })),
                )
            })
            // ── Spam-filter headers (expandable) ──
            .when(!spam_headers.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "message-details-spam".into())
                        .mt_1()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .fs_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::MailDetailsSpamSignals)),
                        )
                        .children(spam_headers.iter().map(|(name, value)| {
                            div()
                                .fs_xs()
                                .text_color(rgb(p.text2))
                                .font_family(crate::type_scale::CODE_FONT)
                                .child(format!("{name}: {value}"))
                        })),
                )
            })
        })
        // ── Raw headers ──
        .when(!raw_headers.is_empty(), |el| {
            el.child(
                div()
                    .debug_selector(|| "message-details-raw".into())
                    .mt_2()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .fs_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::MailDetailsRaw)),
                    )
                    .when(raw_truncated, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "message-details-raw-truncated".into())
                                .fs_xs()
                                .italic()
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::MailDetailsRawTruncated)),
                        )
                    })
                    .children(raw_headers.iter().map(|(name, value)| {
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text2))
                            .child(format!("{name}: {value}"))
                    })),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn full_details() -> MessageDetails {
        MessageDetails {
            from: vec![Recipient::named("Anna", "anna@example.com")],
            sender: vec![Recipient::new("sender@example.com")],
            to: vec![Recipient::new("me@example.com")],
            cc: vec![Recipient::new("cc@example.com")],
            bcc: vec![Recipient::new("bcc@example.com")],
            reply_to: vec![Recipient::new("reply@other.example")],
            subject: Some("Proposal".to_owned()),
            date: Some(1_783_000_000_000),
            received_at: Some(1_783_000_001_000),
            size: Some(48 * 1024),
            message_id: Some("<m1@example.com>".to_owned()),
            spf: AuthResult::Pass,
            dkim: AuthResult::Fail,
            dmarc: AuthResult::Softfail,
            reply_mismatch: true,
            mailed_by: Some("mail.example.com".to_owned()),
            signed_by: Some("example.com".to_owned()),
            reported_by: Some("mx.example.com".to_owned()),
            return_path: Some("<bounce@example.com>".to_owned()),
            delivered_to: vec!["me@example.com".to_owned()],
            received: vec![
                "from mail.example.com by mx.example.com".to_owned(),
                "from localhost by mail.example.com".to_owned(),
            ],
            spam_headers: vec![("X-Spam-Score".to_owned(), "0.1".to_owned())],
            raw_headers: vec![("X-Test".to_owned(), "1".to_owned())],
            raw_headers_truncated: true,
            load_state: DetailsLoadState::Loaded,
        }
    }

    #[gpui::test]
    fn details_panel_renders_all_sections(cx: &mut TestAppContext) {
        let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let details = full_details();
        let (view, cx) = cx.add_window_view(|_, cx| {
            crate::reader::MessageHeader::new(
                env,
                Some("Anna".to_owned()),
                Some("anna@example.com".to_owned()),
                vec![Recipient::new("me@example.com")],
                vec![],
                None,
                None,
                Some(details),
                cx,
            )
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| view.toggle_details(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-details-panel").is_some());
        assert!(cx.debug_bounds("message-details-received").is_some());
        assert!(cx.debug_bounds("message-details-spam").is_some());
        assert!(cx.debug_bounds("message-details-raw").is_some());
        assert!(cx.debug_bounds("message-details-raw-truncated").is_some());
        assert!(cx.debug_bounds("message-details-reply-mismatch").is_some());
    }

    #[gpui::test]
    fn details_panel_loading_and_unavailable_states(cx: &mut TestAppContext) {
        let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);

        // Loading: skeleton shows, no auth grid.
        let mut loading = full_details();
        loading.load_state = DetailsLoadState::Loading;
        let (view, cx) = cx.add_window_view(|_, cx| {
            crate::reader::MessageHeader::new(
                env.clone(),
                Some("Anna".to_owned()),
                Some("anna@example.com".to_owned()),
                vec![],
                vec![],
                None,
                None,
                Some(loading),
                cx,
            )
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| view.toggle_details(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-details-loading").is_some());
        assert!(cx.debug_bounds("message-details-skeleton").is_some());

        // Unavailable: the notice shows.
        let mut unavailable = full_details();
        unavailable.load_state = DetailsLoadState::Unavailable;
        let (view, cx) = cx.add_window_view(|_, cx| {
            crate::reader::MessageHeader::new(
                env,
                Some("Anna".to_owned()),
                Some("anna@example.com".to_owned()),
                vec![],
                vec![],
                None,
                None,
                Some(unavailable),
                cx,
            )
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| view.toggle_details(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-details-unavailable").is_some());
    }

    #[test]
    fn address_list_formats_names_and_addresses() {
        let list = vec![
            Recipient::named("Anna", "anna@example.com"),
            Recipient::new("ben@example.com"),
            Recipient::named("  ", "clara@example.com"),
        ];
        assert_eq!(
            address_list(&list),
            "Anna ‹anna@example.com›, ben@example.com, clara@example.com"
        );
        assert_eq!(address_list(&[]), "—");
    }

    #[test]
    fn recipients_differ_detects_sender_mismatch() {
        let from = vec![Recipient::new("anna@example.com")];
        let same = vec![Recipient::named("Anna", "ANNA@example.com")];
        let different = vec![Recipient::new("other@example.com")];
        assert!(!recipients_differ(&from, &same));
        assert!(recipients_differ(&from, &different));
        assert!(recipients_differ(&from, &[]));
    }
}
