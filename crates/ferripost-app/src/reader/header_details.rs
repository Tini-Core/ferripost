//! The technical details under a message header (ref:
//! `MessageHeaderDetailsPanel`): who wrote to whom, what the mail server
//! reported about the delivery, and the raw headers. Evidence, clearly
//! labelled as such, never a promise that a mail can be trusted.

use crate::reader::ReaderEnv;
use crate::reader::attachments::format_number;
use crate::reader::message_header::{MessageHeader, Recipient};
use crate::theme::Palette;
use crate::type_scale::{CODE_FONT, TypeScale as _};
use chrono::{Local, TimeZone as _};
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, format_full_date};
use ferripost_db::repos::DeliveryEvidence;
use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, SharedString, div, px, relative, rgb};

/// Whether the technical headers are at hand. The data above them is local
/// and always shows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DetailsLoadState {
    /// The mail is being fetched from the server.
    Loading,
    #[default]
    Loaded,
    Unavailable,
}

/// The technical details behind a message header.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageDetails {
    pub from: Vec<Recipient>,
    /// The `Sender:` header.
    pub sender: Vec<Recipient>,
    pub to: Vec<Recipient>,
    pub cc: Vec<Recipient>,
    pub bcc: Vec<Recipient>,
    pub reply_to: Vec<Recipient>,
    pub subject: Option<String>,
    pub date: Option<i64>,
    /// When the server received the message.
    pub received_at: Option<i64>,
    /// Size of the whole message in bytes.
    pub size: Option<i64>,
    pub message_id: Option<String>,
    pub evidence: DeliveryEvidence,
    pub raw_headers: String,
    /// The header block was too long and has been cut.
    pub raw_headers_truncated: bool,
    pub load_state: DetailsLoadState,
}

/// A part of the panel that opens with a click.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Fold {
    Received,
    Spam,
    Raw,
}

/// Renders the panel. `open` lists the parts that are unfolded.
pub(super) fn render_details_panel(
    env: &ReaderEnv,
    details: &MessageDetails,
    open: &[Fold],
    cx: &mut Context<MessageHeader>,
) -> Div {
    let p = env.palette();
    let row = |key: StringKey, value: Div| detail_row(p, env.t(key).into(), value);
    let text = |value: String| div().fs_sm().line_height(relative(1.4)).child(value);
    let sender_differs = !details.sender.is_empty() && differ(&details.sender, &details.from);
    let reply_differs = !details.reply_to.is_empty() && differ(&details.reply_to, &details.from);

    let mut people = vec![row(StringKey::MailDetailsFrom, addresses(p, &details.from))];
    if sender_differs {
        let list = addresses(p, &details.sender);
        people.push(row(StringKey::MailDetailsSender, list));
    }
    if reply_differs {
        let list = addresses(p, &details.reply_to);
        people.push(row(StringKey::MailDetailsReplyTo, list));
    }
    people.push(row(StringKey::MailDetailsTo, addresses(p, &details.to)));
    for (key, list) in [
        (StringKey::MailDetailsCc, &details.cc),
        (StringKey::MailDetailsBcc, &details.bcc),
    ] {
        if !list.is_empty() {
            people.push(row(key, addresses(p, list)));
        }
    }

    let subject = details.subject.clone().unwrap_or_else(|| "—".to_owned());
    let mut facts = vec![
        row(StringKey::MailDetailsSubject, text(subject)),
        row(
            StringKey::MailDetailsSent,
            text(exact_time(env.lang, details.date)),
        ),
    ];
    if details.received_at.is_some() {
        let time = exact_time(env.lang, details.received_at);
        facts.push(row(StringKey::MailDetailsReceived, text(time)));
    }
    let size = byte_size(env.lang, details.size);
    facts.push(row(StringKey::MailDetailsSize, text(size)));
    if let Some(id) = &details.message_id {
        facts.push(row(StringKey::MailDetailsMessageId, code(id.clone())));
    }

    div()
        .debug_selector(|| "message-details-panel".into())
        .ml(px(52.))
        .mt(px(12.))
        .flex()
        .flex_col()
        .border_t_1()
        .border_b_1()
        .border_color(rgb(p.border))
        .text_color(rgb(p.text2))
        .child(ruled(p, people).border_b_1().border_color(rgb(p.border)))
        .child(ruled(p, facts).border_b_1().border_color(rgb(p.border)))
        .child(section_head(env))
        .map(|panel| match details.load_state {
            DetailsLoadState::Loading => panel.child(
                div()
                    .debug_selector(|| "message-details-loading".into())
                    .flex()
                    .gap(px(10.))
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(13.))
                    .children((0..3).map(|_| div().flex_1().h(px(30.)).bg(rgb(p.hover)))),
            ),
            DetailsLoadState::Unavailable => panel.child(
                note(p, env.t(StringKey::MailDetailsUnavailable))
                    .debug_selector(|| "message-details-unavailable".into()),
            ),
            DetailsLoadState::Loaded => panel.children(technical(env, details, open, cx)),
        })
}

fn section_head(env: &ReaderEnv) -> Div {
    let p = env.palette();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(12.))
        .pt(px(11.))
        .pb(px(8.))
        .fs_xs()
        .line_height(relative(1.4))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text))
                .child(env.t(StringKey::MailDetailsSecurity)),
        )
        .child(
            div()
                .italic()
                .child(env.t(StringKey::MailDetailsSecurityNote)),
        )
}

/// Everything below the section head once the headers are known.
fn technical(
    env: &ReaderEnv,
    details: &MessageDetails,
    open: &[Fold],
    cx: &mut Context<MessageHeader>,
) -> Vec<AnyElement> {
    let p = env.palette();
    let found = &details.evidence;
    let results = [
        ("SPF", &found.spf),
        ("DKIM", &found.dkim),
        ("DMARC", &found.dmarc),
    ];
    let mut parts = vec![
        div()
            .debug_selector(|| "message-details-checks".into())
            .flex()
            .flex_col()
            .border_t_1()
            .border_b_1()
            .border_color(rgb(p.border))
            .children(results.into_iter().enumerate().map(|(at, (name, word))| {
                auth_signal(env, name, word.as_deref())
                    .when(at > 0, |el| el.border_t_1().border_color(rgb(p.border)))
            }))
            .into_any_element(),
    ];
    if reply_leaves_domain(details) {
        let text = format!("↳ {}", env.t(StringKey::MailDetailsReplyMismatch));
        parts.push(
            note(p, text)
                .debug_selector(|| "message-details-reply-mismatch".into())
                .text_color(rgb(p.accent))
                .border_b_1()
                .border_color(rgb(p.border))
                .into_any_element(),
        );
    }
    let delivered_to = found.delivered_to.join(" · ");
    let rows: Vec<Div> = [
        (StringKey::MailDetailsMailedBy, found.mailed_by.clone()),
        (StringKey::MailDetailsSignedBy, found.signed_by.clone()),
        (StringKey::MailDetailsReportedBy, found.reported_by.clone()),
        (StringKey::MailDetailsReturnPath, found.return_path.clone()),
        (
            StringKey::MailDetailsDeliveredTo,
            (!delivered_to.is_empty()).then_some(delivered_to),
        ),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some(detail_row(p, env.t(key).into(), code(value?))))
    .collect();
    if !rows.is_empty() {
        parts.push(ruled(p, rows).into_any_element());
    }

    if !found.received.is_empty() {
        let n = found.received.len().to_string();
        let title = env.fmt(StringKey::MailDetailsReceivedPath, &[("n", &n)]);
        parts.push(fold(p, Fold::Received, title, open, cx, || {
            let hops = found.received.iter().enumerate().map(|(at, hop)| {
                div()
                    .flex()
                    .child(div().flex_none().w(px(22.)).child(format!("{}.", at + 1)))
                    .child(div().flex_1().min_w_0().child(hop.clone()))
            });
            code_block().px(px(12.)).pb(px(10.)).children(hops)
        }));
    }
    if !found.spam_headers.is_empty() {
        let title = env.t(StringKey::MailDetailsSpamSignals).to_owned();
        parts.push(fold(p, Fold::Spam, title, open, cx, || {
            let headers = found.spam_headers.iter();
            let rows = headers.map(|(name, value)| {
                detail_row(p, SharedString::from(name.clone()), code(value.clone()))
            });
            ruled(p, rows.collect())
        }));
    }
    if !details.raw_headers.is_empty() {
        let title = env.t(StringKey::MailDetailsRaw).to_owned();
        parts.push(fold(p, Fold::Raw, title, open, cx, || {
            div()
                .when(details.raw_headers_truncated, |el| {
                    let text = env.t(StringKey::MailDetailsRawTruncated);
                    el.child(
                        note(p, text).debug_selector(|| "message-details-raw-truncated".into()),
                    )
                })
                .child(
                    code_block()
                        .id("message-details-raw-text")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .px(px(12.))
                        .pt(px(10.))
                        .pb(px(14.))
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.content))
                        .child(details.raw_headers.trim_end().replace("\r\n", "\n")),
                )
        }));
    }
    parts
}

/// The result of one check, with a colored edge.
fn auth_signal(env: &ReaderEnv, protocol: &'static str, word: Option<&str>) -> Div {
    let p = env.palette();
    let (key, color) = match word {
        Some("pass") => (StringKey::MailDetailsAuthPass, p.success),
        Some("fail") => (StringKey::MailDetailsAuthFail, p.danger),
        Some("softfail") => (StringKey::MailDetailsAuthSoftfail, p.danger),
        Some("neutral") => (StringKey::MailDetailsAuthNeutral, p.danger),
        Some("temperror") => (StringKey::MailDetailsAuthTemperror, p.danger),
        Some("permerror") => (StringKey::MailDetailsAuthPermerror, p.danger),
        Some("none") => (StringKey::MailDetailsAuthNone, p.text3),
        _ => (StringKey::MailDetailsAuthUnknown, p.text3),
    };
    let quiet = color == p.text3;
    div().flex().child(div().w(px(3.)).bg(rgb(color))).child(
        div()
            .flex_1()
            .flex()
            .justify_between()
            .gap(px(8.))
            .px(px(12.))
            .py(px(9.))
            .fs_xs()
            .line_tight()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(protocol),
            )
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if quiet { p.text2 } else { color }))
                    .child(env.t(key)),
            ),
    )
}

/// A part with a title that shows or hides `content`.
fn fold(
    p: &'static Palette,
    part: Fold,
    title: String,
    open: &[Fold],
    cx: &mut Context<MessageHeader>,
    content: impl FnOnce() -> Div,
) -> AnyElement {
    let name = match part {
        Fold::Received => "message-details-received",
        Fold::Spam => "message-details-spam",
        Fold::Raw => "message-details-raw",
    };
    let is_open = open.contains(&part);
    div()
        .border_t_1()
        .border_color(rgb(p.border))
        .child(
            div()
                .id(name)
                .debug_selector(move || name.into())
                .flex()
                .gap(px(6.))
                .px(px(12.))
                .py(px(9.))
                .cursor_pointer()
                .fs_xs()
                .line_height(relative(1.3))
                .font_weight(FontWeight::MEDIUM)
                .hover(|el| el.bg(rgb(p.selected)).text_color(rgb(p.text)))
                .on_click(cx.listener(move |header, _: &gpui::ClickEvent, _, cx| {
                    header.toggle_fold(part, cx);
                }))
                .child(if is_open { "▾" } else { "▸" })
                .child(title),
        )
        .when(is_open, |el| {
            el.child(content().debug_selector(move || format!("{name}-open")))
        })
        .into_any_element()
}

/// Rows with a line between them.
fn ruled(p: &Palette, rows: Vec<Div>) -> Div {
    let rows = rows
        .into_iter()
        .enumerate()
        .map(|(at, row)| row.when(at > 0, |el| el.border_t_1().border_color(rgb(p.border))));
    div().flex().flex_col().children(rows)
}

fn detail_row(p: &Palette, label: SharedString, value: Div) -> Div {
    div()
        .flex()
        .gap(px(10.))
        .px(px(12.))
        .py(px(8.))
        .child(
            div()
                .w(px(86.))
                .flex_none()
                .fs_xs()
                .line_height(relative(1.45))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .child(label),
        )
        .child(value.flex_1().min_w_0())
}

fn code_block() -> Div {
    div()
        .flex()
        .flex_col()
        .fs_xs()
        .line_height(relative(1.5))
        .font_family(CODE_FONT)
}

fn code(value: String) -> Div {
    code_block().child(value)
}

fn note(p: &Palette, text: impl Into<SharedString>) -> Div {
    div()
        .px(px(12.))
        .py(px(8.))
        .fs_xs()
        .line_height(relative(1.45))
        .italic()
        .text_color(rgb(p.text2))
        .child(text.into())
}

/// "Anna ‹anna@example.com›", one after the other.
fn addresses(p: &Palette, list: &[Recipient]) -> Div {
    let row = div()
        .flex()
        .flex_wrap()
        .gap_x(px(10.))
        .gap_y(px(5.))
        .fs_sm()
        .line_height(relative(1.4));
    if list.is_empty() {
        return row.text_color(rgb(p.text3)).child("—");
    }
    row.children(list.iter().map(|person| {
        let name = person.name.as_deref().map(str::trim);
        let name = name.filter(|name| !name.is_empty()).map(str::to_owned);
        let address = if name.is_some() {
            format!("‹{}›", person.address)
        } else {
            person.address.clone()
        };
        div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(4.))
            .when_some(name, |el, name| {
                el.child(div().font_weight(FontWeight::MEDIUM).child(name))
            })
            .child(div().fs_xs().child(address))
    }))
}

fn differ(a: &[Recipient], b: &[Recipient]) -> bool {
    a.len() != b.len()
        || a.iter()
            .zip(b)
            .any(|(a, b)| !a.address.eq_ignore_ascii_case(&b.address))
}

/// An answer would go to another domain than that of the visible sender.
fn reply_leaves_domain(details: &MessageDetails) -> bool {
    let domain = |person: &Recipient| {
        let address = person.address.to_lowercase();
        address.rsplit('@').next().map(str::to_owned)
    };
    let Some(from) = details.from.first().and_then(domain) else {
        return false;
    };
    let mut reply_to = details.reply_to.iter().filter_map(domain);
    reply_to.any(|reply| reply != from)
}

/// Day and time to the second, with the distance to UTC.
fn exact_time(lang: Language, at_ms: Option<i64>) -> String {
    let Some(at) = at_ms.and_then(|ms| Local.timestamp_millis_opt(ms).single()) else {
        return "—".to_owned();
    };
    let day = format_full_date(lang, at.date_naive());
    let at_word = match lang {
        Language::En => "at",
        Language::De => "um",
    };
    format!("{day} {at_word} {}", at.format("%H:%M:%S (UTC%:z)"))
}

fn byte_size(lang: Language, size: Option<i64>) -> String {
    const MEGABYTE: f64 = 1024. * 1024.;
    match size {
        None => "—".to_owned(),
        Some(size) if size as f64 >= MEGABYTE => {
            format!("{} MB", format_number(size as f64 / MEGABYTE, 1, lang))
        }
        Some(size) => format!("{} kB", format_number(size as f64 / 1024., 1, lang)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn details(load_state: DetailsLoadState) -> MessageDetails {
        MessageDetails {
            from: vec![Recipient::named("Anna", "anna@example.com")],
            sender: vec![Recipient::new("sender@example.com")],
            to: vec![Recipient::new("me@example.com")],
            cc: vec![Recipient::new("cc@example.com")],
            reply_to: vec![Recipient::new("reply@other.example")],
            subject: Some("Proposal".to_owned()),
            date: Some(1_783_000_000_000),
            size: Some(48 * 1024),
            evidence: DeliveryEvidence {
                spf: Some("pass".to_owned()),
                dkim: Some("permerror".to_owned()),
                received: vec!["from a by b".to_owned(), "from c by a".to_owned()],
                spam_headers: vec![("X-Spam-Score".to_owned(), "0.1".to_owned())],
                ..DeliveryEvidence::default()
            },
            raw_headers: "X-Test: 1\r\n".to_owned(),
            raw_headers_truncated: true,
            load_state,
            ..MessageDetails::default()
        }
    }

    fn show(
        cx: &mut TestAppContext,
        load_state: DetailsLoadState,
    ) -> (Entity<MessageHeader>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let env = ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En);
            let details = Some(details(load_state));
            let sender = Some("anna@example.com".to_owned());
            MessageHeader::new(env, None, sender, vec![], vec![], None, None, details, cx)
        });
        view.update(cx, |view, cx| view.toggle_details(cx));
        cx.run_until_parked();
        (view, cx)
    }

    #[gpui::test]
    fn the_technical_parts_open_with_a_click(cx: &mut TestAppContext) {
        let (_, cx) = show(cx, DetailsLoadState::Loaded);
        assert!(cx.debug_bounds("message-details-checks").is_some());
        assert!(cx.debug_bounds("message-details-reply-mismatch").is_some());
        for (part, content) in [
            ("message-details-raw", "message-details-raw-open"),
            ("message-details-spam", "message-details-spam-open"),
            ("message-details-received", "message-details-received-open"),
        ] {
            assert!(cx.debug_bounds(content).is_none());
            let title = cx.debug_bounds(part).expect("title");
            cx.simulate_click(title.center(), gpui::Modifiers::default());
            assert!(cx.debug_bounds(content).is_some(), "{content}");
        }
        assert!(cx.debug_bounds("message-details-raw-truncated").is_some());
    }

    #[gpui::test]
    fn missing_headers_say_so(cx: &mut TestAppContext) {
        let (_, cx) = show(cx, DetailsLoadState::Unavailable);
        assert!(cx.debug_bounds("message-details-unavailable").is_some());
        assert!(cx.debug_bounds("message-details-checks").is_none());
        let (_, cx) = show(cx, DetailsLoadState::Loading);
        assert!(cx.debug_bounds("message-details-loading").is_some());
    }

    #[test]
    fn sizes_and_domains() {
        assert_eq!(byte_size(Language::En, Some(500)), "0.5 kB");
        assert_eq!(byte_size(Language::De, Some(1_572_864)), "1,5 MB");
        assert_eq!(byte_size(Language::De, None), "—");
        let mut mail = details(DetailsLoadState::Loaded);
        assert!(reply_leaves_domain(&mail));
        mail.reply_to = vec![Recipient::new("other@EXAMPLE.com")];
        assert!(!reply_leaves_domain(&mail));
        mail.reply_to.clear();
        assert!(!reply_leaves_domain(&mail));
    }
}
