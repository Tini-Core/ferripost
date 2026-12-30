//! "Who answered" in the Guests section, for an event the user organizes: a
//! tally of the answers, and per guest how the invitation went, when they
//! answered and what they wrote, a proposal for another time, and the mails
//! that can go out again.

use crate::corners::Corners as _;
use chrono::Datelike as _;
use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::{
    DeliveryChannel, DeliveryState, EventSchedulingInfo, GuestAnswer, GuestDelivery, GuestProposal,
};
use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Div, FontWeight, div, px, rgb};

use super::editor_fields::{link_button, scope_button};
use super::event_editor::EventEditor;
use super::format::{hhmm, month_short, short_day_month};
use super::types::CalendarAttendee;
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke};
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;

const DAY_MS: i64 = 86_400_000;

/// What is known about an event that was sent.
#[derive(Clone, Copy)]
pub struct Tracking<'a> {
    pub info: &'a EventSchedulingInfo,
    /// Reminders can go out now.
    pub can_send: bool,
    /// They cannot because the editor holds unsaved changes.
    pub save_first: bool,
}

impl Tracking<'_> {
    pub fn delivery(&self, email: &str) -> Option<&GuestDelivery> {
        find(&self.info.delivery, email, |row| &row.recipient)
    }

    fn answer(&self, email: &str) -> Option<&GuestAnswer> {
        find(&self.info.answers, email, |row| &row.email)
    }

    pub fn proposal(&self, email: &str) -> Option<&GuestProposal> {
        find(&self.info.proposals, email, |row| &row.email)
    }

    /// The invitation can be sent again to this guest.
    pub fn has_actions(&self, guest: &CalendarAttendee) -> bool {
        self.can_send
            && self
                .delivery(&guest.email)
                .is_some_and(|row| delivery_failed(row) || !answered(guest))
    }
}

fn find<'a, T>(rows: &'a [T], email: &str, address: impl Fn(&T) -> &String) -> Option<&'a T> {
    rows.iter()
        .find(|row| address(row).eq_ignore_ascii_case(email))
}

pub fn delivery_failed(delivery: &GuestDelivery) -> bool {
    matches!(
        delivery.state,
        DeliveryState::Rejected | DeliveryState::Failed
    )
}

fn answered(guest: &CalendarAttendee) -> bool {
    !guest.partstat.eq_ignore_ascii_case("NEEDS-ACTION")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GuestTally {
    pub accepted: usize,
    pub maybe: usize,
    pub declined: usize,
    pub open: usize,
    pub failed: usize,
}

/// Guests by where they stand. Who has not answered an invitation that did
/// not arrive counts as not delivered.
pub fn tally_of(guests: &[&CalendarAttendee], tracking: Tracking<'_>) -> GuestTally {
    let mut tally = GuestTally::default();
    for guest in guests {
        let count = match guest.partstat.to_ascii_uppercase().as_str() {
            "ACCEPTED" => &mut tally.accepted,
            "TENTATIVE" => &mut tally.maybe,
            "DECLINED" => &mut tally.declined,
            _ if tracking.delivery(&guest.email).is_some_and(delivery_failed) => &mut tally.failed,
            _ => &mut tally.open,
        };
        *count += 1;
    }
    tally
}

/// Guests the invitation reached, as far as known, who have not answered.
pub fn remindable_guests(guests: &[&CalendarAttendee], tracking: Tracking<'_>) -> Vec<String> {
    guests
        .iter()
        .filter(|guest| !answered(guest))
        .filter(|guest| {
            tracking
                .delivery(&guest.email)
                .is_some_and(|row| !delivery_failed(row) && row.state != DeliveryState::Queued)
        })
        .map(|guest| guest.email.to_lowercase())
        .collect()
}

/// Whole days since the invitation went out; `None` below one day.
pub fn days_without_answer(sent_at: i64, now_ms: i64) -> Option<i64> {
    let days = (now_ms - sent_at).div_euclid(DAY_MS);
    (days >= 1).then_some(days)
}

/// "11 Dec, 10:42" / "11. Dez., 10:42".
pub fn short_when(env: &ReaderEnv, at_ms: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(at_ms) else {
        return String::new();
    };
    let day = at.with_timezone(&chrono::Local).date_naive();
    let dot = env.label(".", "");
    let month = month_short(env.lang, day.month());
    format!("{}{dot} {month}, {}", day.day(), hhmm(at_ms))
}

/// The bar and the words: "4 · 1 accepted · 1 maybe · 2 no reply".
pub fn render_guest_tally(
    env: &ReaderEnv,
    guests: &[&CalendarAttendee],
    tracking: Tracking<'_>,
) -> Div {
    let p = env.palette();
    let tally = tally_of(guests, tracking);
    let shown: Vec<(usize, StringKey, u32)> = [
        (tally.accepted, StringKey::OtTallyAccepted, p.success),
        (tally.maybe, StringKey::OtTallyMaybe, p.text2),
        (tally.declined, StringKey::OtTallyDeclined, p.danger),
        (tally.open, StringKey::OtTallyOpen, p.border),
        (tally.failed, StringKey::OtTallyFailed, p.danger),
    ]
    .into_iter()
    .filter(|(count, ..)| *count > 0)
    .collect();
    let words = shown.iter().fold(guests.len().to_string(), |words, part| {
        let part = env.fmt(part.1, &[("n", &part.0.to_string())]);
        format!("{words} · {part}")
    });
    let total = guests.len().max(1) as f32;
    let bar = shown.iter().map(|(count, _, color)| {
        div()
            .h_full()
            .min_w(px(6.))
            .flex_grow_1()
            .flex_basis(gpui::relative(*count as f32 / total))
            .flex_shrink(1.)
            .corner(3.)
            .bg(rgb(*color))
    });
    div()
        .debug_selector(|| "guest-tally".into())
        .mt(px(2.))
        .mb(px(6.))
        .child(div().flex().gap(px(2.)).h(px(6.)).children(bar))
        .child(
            div()
                .mt(px(5.))
                .fs_xs()
                .line_tight()
                .text_color(rgb(p.text2))
                .child(words),
        )
}

/// "Remind 2 guests who have not answered", or why that is not possible now.
pub fn render_remind_button(
    env: &ReaderEnv,
    guests: &[&CalendarAttendee],
    tracking: Tracking<'_>,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    let p = env.palette();
    let open = remindable_guests(guests, tracking);
    let row = div().flex().mt(px(2.)).mb(px(8.));
    if open.is_empty() {
        return None;
    }
    if tracking.save_first {
        return Some(
            row.debug_selector(|| "remind-save-first".into())
                .fs_xs()
                .line_height(gpui::relative(1.45))
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::OtSaveFirst)),
        );
    }
    if !tracking.can_send {
        return None;
    }
    let label = match open.len() {
        1 => env.t(StringKey::OtRemind1).to_owned(),
        n => env.fmt(StringKey::OtRemindN, &[("n", &n.to_string())]),
    };
    let bell = icon_with_stroke(IconKind::Bell, 14., 2.1, rgb(p.text));
    let button = scope_button("editor-remind-all", "", p)
        .flex()
        .items_center()
        .gap(px(6.))
        .child(bell)
        .child(label)
        .on_click(cx.listener(move |editor, _, _, cx| {
            editor.open_remind_prompt(open.clone(), cx);
        }));
    Some(row.child(button))
}

/// A line under a guest: an icon and small text.
fn note(icon: IconKind, color: u32) -> Div {
    div()
        .flex()
        .w_full()
        .items_start()
        .gap(px(5.))
        .fs_xs()
        .line_height(gpui::relative(1.45))
        .text_color(rgb(color))
        .child(
            div()
                .mt(px(2.))
                .child(icon_with_stroke(icon, 14., 2.1, rgb(color))),
        )
}

fn quote(text: &str, env: &ReaderEnv) -> Div {
    let p = env.palette();
    let quoted = match env.lang {
        ferripost_core::Language::De => format!("„{text}“"),
        ferripost_core::Language::En => format!("“{text}”"),
    };
    note(IconKind::Comment, p.text2).child(div().flex_1().min_w_0().italic().child(quoted))
}

/// What happened to the invitation for this guest: the icon, the words and
/// whether it is a failure.
fn delivery_words(
    env: &ReaderEnv,
    guest: &CalendarAttendee,
    tracking: Tracking<'_>,
) -> Option<(IconKind, String, bool)> {
    let waiting = || {
        let words = env.t(StringKey::IvDelWaiting).to_owned();
        Some((IconKind::Clock, words, false))
    };
    let Some(row) = tracking.delivery(&guest.email) else {
        return tracking.info.send_waiting.then(waiting).flatten();
    };
    if row.state == DeliveryState::Queued {
        return waiting();
    }
    let server = row.channel == DeliveryChannel::Server;
    if delivery_failed(row) {
        let parts: Vec<&str> = [&row.code, &row.detail]
            .into_iter()
            .filter_map(|part| part.as_deref().filter(|part| !part.is_empty()))
            .collect();
        let detail = if parts.is_empty() {
            "–".to_owned()
        } else {
            parts.join(", ")
        };
        let key = match row.state {
            _ if server => StringKey::IvDelServerFailed,
            DeliveryState::Rejected => StringKey::IvDelRejected,
            _ => StringKey::IvDelFailed,
        };
        let words = env.fmt(key, &[("detail", &detail)]);
        return Some((IconKind::Alert, words, true));
    }
    let at = |key, ms| env.fmt(key, &[("when", &short_when(env, ms))]);
    let mut parts: Vec<String> = Vec::new();
    if server {
        if row.state == DeliveryState::Delivered {
            parts.push(env.t(StringKey::IvDelServer).to_owned());
        }
    } else if row.state == DeliveryState::Sent {
        parts.push(at(StringKey::IvDelSent, row.updated_at));
    }
    parts.extend(row.reminded_at.map(|ms| at(StringKey::OtReminded, ms)));
    if answered(guest) {
        let received = tracking.answer(&guest.email).and_then(|a| a.received_at);
        parts.extend(received.map(|ms| at(StringKey::OtAnswered, ms)));
    } else if row.state == DeliveryState::Sent {
        let since = row.reminded_at.unwrap_or(row.updated_at);
        match days_without_answer(since, env.now.timestamp_millis()) {
            None => {}
            Some(1) => parts.push(env.t(StringKey::OtNoAnswerDay).to_owned()),
            Some(n) => parts.push(env.fmt(StringKey::OtNoAnswerDays, &[("n", &n.to_string())])),
        }
    }
    let icon = if server {
        IconKind::Server
    } else {
        IconKind::Check
    };
    (!parts.is_empty()).then(|| (icon, parts.join(" · "), false))
}

/// Delivery, comment, proposal and actions under one guest row.
pub fn render_guest_lines(
    editor: &EventEditor,
    guest: &CalendarAttendee,
    idx: usize,
    tracking: Tracking<'_>,
    cx: &mut Context<EventEditor>,
) -> Vec<Div> {
    let env = &editor.env;
    let p = env.palette();
    let mut lines = Vec::new();
    let actions = || {
        div()
            .flex()
            .flex_wrap()
            .w_full()
            .gap_x(px(14.))
            .gap_y(px(4.))
            .mt(px(2.))
            .fs_xs()
            .line_tight()
    };

    if let Some((icon, words, failed)) = delivery_words(env, guest, tracking) {
        let color = if failed { p.danger } else { p.text2 };
        let by_mail = icon != IconKind::Server;
        lines.push(
            note(icon, color)
                .debug_selector(move || format!("guest-delivery-{idx}"))
                .child(
                    div()
                        .id(("guest-delivery", idx))
                        .flex_1()
                        .min_w_0()
                        .when(by_mail && !failed, |el| {
                            let hint = env.t(StringKey::IvDelSentTip).to_owned();
                            el.tooltip(tooltip_for(hint, None, env.lang))
                        })
                        .child(words),
                ),
        );
    }
    if answered(guest)
        && let Some(comment) = tracking
            .answer(&guest.email)
            .and_then(|a| a.comment.as_deref())
    {
        lines.push(quote(comment, env));
    }
    if let Some(proposal) = tracking.proposal(&guest.email) {
        let day = chrono::DateTime::from_timestamp_millis(proposal.start_utc)
            .map(|at| at.with_timezone(&chrono::Local).date_naive())
            .map(|day| short_day_month(env.lang, day))
            .unwrap_or_default();
        let (start, end) = (hhmm(proposal.start_utc), hhmm(proposal.end_utc));
        lines.push(
            note(IconKind::Swap, p.text2).child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(format!("{day}, {start} – {end}")),
            ),
        );
        lines.extend(proposal.comment.as_deref().map(|text| quote(text, env)));
        if let Some(thread) = proposal.thread_key.clone() {
            lines.push(
                actions().child(
                    link_button(
                        ("guest-proposal", idx),
                        env.t(StringKey::OtLookAtProposal),
                        p,
                    )
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        editor.open_proposal_thread(&thread, window, cx);
                    })),
                ),
            );
        }
    }
    if editor.is_guest_open(&guest.email) && tracking.has_actions(guest) {
        let failed = tracking.delivery(&guest.email).is_some_and(delivery_failed);
        let again = if failed {
            StringKey::OtSendAgainShort
        } else {
            StringKey::OtSendAgain
        };
        let copied = editor.copied_guest() == Some(guest.email.as_str());
        let copy = if copied {
            StringKey::OtCopied
        } else {
            StringKey::OtCopyAddress
        };
        let (resend, address) = (guest.email.clone(), guest.email.clone());
        lines.push(
            actions()
                .debug_selector(move || format!("guest-actions-{idx}"))
                .child(
                    link_button(("attendee-remind", idx), env.t(again), p).on_click(cx.listener(
                        move |editor, _, window, cx| {
                            editor.resend_to_guest(&resend, window, cx);
                        },
                    )),
                )
                .child(
                    link_button(("attendee-copy", idx), env.t(copy), p).on_click(cx.listener(
                        move |editor, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                            editor.set_copied_guest(Some(address.clone()), cx);
                        },
                    )),
                ),
        );
    }
    lines
}
