//! Organizer guest tracking UI: `GuestTally`, `RemindButton`, per-guest delivery
//! status line, and guest row actions (Send again, Copy address, proposal jump).

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::{DeliveryChannel, DeliveryState, EventSchedulingInfo, GuestDelivery};
use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Div, FontWeight, div, px, rgb};

use crate::calendar_ui::event_editor::EventEditor;
use crate::calendar_ui::types::CalendarAttendee;
use crate::reader::ReaderEnv;

const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GuestTallyCounts {
    pub accepted: usize,
    pub maybe: usize,
    pub declined: usize,
    pub open: usize,
    pub failed: usize,
}

impl GuestTallyCounts {
    pub fn total(self) -> usize {
        self.accepted + self.maybe + self.declined + self.open
    }
}

pub fn tally_of(guests: &[&CalendarAttendee], delivery: &[GuestDelivery]) -> GuestTallyCounts {
    let mut t = GuestTallyCounts::default();
    for g in guests {
        match g.partstat.to_ascii_uppercase().as_str() {
            "ACCEPTED" => t.accepted += 1,
            "TENTATIVE" => t.maybe += 1,
            "DECLINED" => t.declined += 1,
            _ => t.open += 1,
        }
        if let Some(d) = delivery
            .iter()
            .find(|d| d.recipient.eq_ignore_ascii_case(&g.email))
            && matches!(d.state, DeliveryState::Failed | DeliveryState::Rejected)
        {
            t.failed += 1;
        }
    }
    t
}

/// Guests who haven't answered yet (NEEDS-ACTION) and can be reminded.
pub fn remindable_guests(guests: &[&CalendarAttendee]) -> Vec<String> {
    guests
        .iter()
        .filter(|g| {
            let ps = g.partstat.to_ascii_uppercase();
            ps.is_empty() || ps == "NEEDS-ACTION"
        })
        .map(|g| g.email.clone())
        .collect()
}

pub fn days_without_answer(updated_at: i64, now_ms: i64) -> Option<i64> {
    let diff = now_ms - updated_at;
    let days = diff / DAY_MS;
    (days >= 1).then_some(days)
}

pub fn format_short_when(env: &ReaderEnv, at_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at_ms)
        .map(|dt| {
            crate::calendar_ui::format::medium_date(
                env.lang,
                dt.with_timezone(&chrono::Local).date_naive(),
            )
        })
        .unwrap_or_default()
}

/// Renders the color-segmented `GuestTally` bar + counts + `RemindButton`.
pub fn render_guest_tally(
    editor: &EventEditor,
    guests: &[&CalendarAttendee],
    info: Option<&EventSchedulingInfo>,
    unsaved: bool,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    if guests.is_empty() {
        return None;
    }
    let env = &editor.env;
    let p = env.palette();
    let delivery = info.map(|i| i.delivery.as_slice()).unwrap_or(&[]);
    let tally = tally_of(guests, delivery);
    let total = tally.total().max(1) as f32;
    let bar_w = 240.0_f32;

    let mut counts: Vec<String> = Vec::new();
    if tally.accepted > 0 {
        counts.push(env.fmt(
            StringKey::OtTallyAccepted,
            &[("n", &tally.accepted.to_string())],
        ));
    }
    if tally.maybe > 0 {
        counts.push(env.fmt(StringKey::OtTallyMaybe, &[("n", &tally.maybe.to_string())]));
    }
    if tally.declined > 0 {
        counts.push(env.fmt(
            StringKey::OtTallyDeclined,
            &[("n", &tally.declined.to_string())],
        ));
    }
    if tally.open > 0 {
        counts.push(env.fmt(StringKey::OtTallyOpen, &[("n", &tally.open.to_string())]));
    }
    if tally.failed > 0 {
        counts.push(env.fmt(
            StringKey::OtTallyFailed,
            &[("n", &tally.failed.to_string())],
        ));
    }

    let remindable = remindable_guests(guests);
    let can_remind = editor.is_existing()
        && editor.is_organizer()
        && !editor.is_read_only()
        && !remindable.is_empty();

    let remind_label = if remindable.len() == 1 {
        env.t(StringKey::OtRemind1).to_owned()
    } else {
        env.fmt(
            StringKey::OtRemindN,
            &[("n", &remindable.len().to_string())],
        )
    };

    Some(
        div()
            .debug_selector(|| "guest-tally".into())
            .mb_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .w(px(bar_w))
                    .h(px(6.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(rgb(p.border))
                    .flex()
                    .when(tally.accepted > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(px((tally.accepted as f32 / total) * bar_w))
                                .bg(rgb(p.success)),
                        )
                    })
                    .when(tally.maybe > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(px((tally.maybe as f32 / total) * bar_w))
                                .bg(rgb(p.warning)),
                        )
                    })
                    .when(tally.declined > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(px((tally.declined as f32 / total) * bar_w))
                                .bg(rgb(p.danger)),
                        )
                    }),
            )
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(if tally.failed > 0 { p.danger } else { p.text2 }))
                    .child(counts.join(" · ")),
            )
            .when(can_remind, |el| {
                if unsaved {
                    el.child(
                        div()
                            .debug_selector(|| "remind-save-first".into())
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::OtSaveFirst)),
                    )
                } else {
                    let emails = remindable.clone();
                    el.child(
                        div()
                            .id("editor-remind-all")
                            .debug_selector(|| "editor-remind-all".into())
                            .cursor_pointer()
                            .fs_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.accent))
                            .on_click(cx.listener(move |ed, _, _, cx| {
                                ed.open_remind_prompt(emails.clone(), cx);
                            }))
                            .child(remind_label),
                    )
                }
            }),
    )
}

/// Renders the delivery/answer/reminder subline and row actions (`Send again`,
/// `Copy address`, `Look at the proposal`) beneath a single guest row.
pub fn render_guest_subline(
    editor: &EventEditor,
    guest: &CalendarAttendee,
    idx: usize,
    info: Option<&EventSchedulingInfo>,
    unsaved: bool,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    let env = &editor.env;
    let p = env.palette();
    let now_ms = env.now.timestamp_millis();

    let delivery = info.and_then(|i| {
        i.delivery
            .iter()
            .find(|d| d.recipient.eq_ignore_ascii_case(&guest.email))
    });
    let answer = info.and_then(|i| {
        i.answers
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&guest.email))
    });
    let proposal = info.and_then(|i| {
        i.proposals
            .iter()
            .find(|pr| pr.email.eq_ignore_ascii_case(&guest.email))
    });
    let send_waiting = info.is_some_and(|i| i.send_waiting);

    let mut status_text: Option<(String, bool)> = None;
    if let Some(d) = delivery {
        let detail = d.detail.as_deref().or(d.code.as_deref()).unwrap_or("—");
        match (d.channel, d.state) {
            (DeliveryChannel::Mail, DeliveryState::Queued) => {
                status_text = Some((env.t(StringKey::IvDelWaiting).to_owned(), false));
            }
            (DeliveryChannel::Mail, DeliveryState::Sent) => {
                let mut msg = env.fmt(
                    StringKey::IvDelSent,
                    &[("when", &format_short_when(env, d.updated_at))],
                );
                if let Some(rem_at) = d.reminded_at {
                    msg.push_str(&format!(
                        " · {}",
                        env.fmt(
                            StringKey::OtReminded,
                            &[("when", &format_short_when(env, rem_at))]
                        )
                    ));
                } else if guest.partstat.eq_ignore_ascii_case("NEEDS-ACTION")
                    && let Some(days) = days_without_answer(d.updated_at, now_ms)
                {
                    let no_ans = if days == 1 {
                        env.t(StringKey::OtNoAnswerDay).to_owned()
                    } else {
                        env.fmt(StringKey::OtNoAnswerDays, &[("n", &days.to_string())])
                    };
                    msg.push_str(&format!(" · {no_ans}"));
                }
                status_text = Some((msg, false));
            }
            (DeliveryChannel::Mail, DeliveryState::Rejected) => {
                status_text = Some((
                    env.fmt(StringKey::IvDelRejected, &[("detail", detail)]),
                    true,
                ));
            }
            (DeliveryChannel::Mail, DeliveryState::Failed | DeliveryState::Unknown) => {
                status_text = Some((env.fmt(StringKey::IvDelFailed, &[("detail", detail)]), true));
            }
            (DeliveryChannel::Server, DeliveryState::Delivered | DeliveryState::Sent) => {
                status_text = Some((env.t(StringKey::IvDelServer).to_owned(), false));
            }
            (DeliveryChannel::Server, DeliveryState::Queued) => {
                status_text = Some((env.t(StringKey::IvDelWaiting).to_owned(), false));
            }
            (DeliveryChannel::Server, _) => {
                status_text = Some((
                    env.fmt(StringKey::IvDelServerFailed, &[("detail", detail)]),
                    true,
                ));
            }
            _ => {}
        }
    } else if send_waiting {
        status_text = Some((env.t(StringKey::IvDelWaiting).to_owned(), false));
    }

    let answer_line = answer.map(|a| {
        let mut s = env.fmt(
            StringKey::OtAnswered,
            &[("when", &format_short_when(env, a.received_at))],
        );
        if let Some(comment) = &a.comment {
            s.push_str(&format!(" — “{comment}”"));
        }
        s
    });

    let can_resend = editor.is_existing()
        && editor.is_organizer()
        && !editor.is_read_only()
        && !unsaved
        && editor.has_resend_handler();
    let is_copied = editor.copied_guest() == Some(guest.email.as_str());
    let email_copy = guest.email.clone();
    let email_resend = guest.email.clone();

    let mut col = div().flex().flex_col().gap_0p5().pl_2().mt_0p5();
    if let Some((msg, is_err)) = status_text {
        col = col.child(
            div()
                .debug_selector(move || format!("guest-delivery-{idx}"))
                .fs_xs()
                .text_color(rgb(if is_err { p.danger } else { p.text3 }))
                .child(msg),
        );
    }
    if let Some(ans) = answer_line {
        col = col.child(div().fs_xs().italic().text_color(rgb(p.text2)).child(ans));
    }
    if let Some(prop) = proposal {
        let thread_key = prop.thread_key.clone();
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .fs_xs()
                .child(
                    div()
                        .text_color(rgb(p.warning))
                        .child(env.t(StringKey::OtProposes)),
                )
                .when_some(thread_key, |el, tk| {
                    el.child(
                        div()
                            .id(("guest-proposal", idx))
                            .debug_selector(move || format!("guest-proposal-{idx}"))
                            .cursor_pointer()
                            .text_color(rgb(p.accent))
                            .on_click(cx.listener(move |ed, _, window, cx| {
                                ed.open_proposal_thread(&tk, window, cx);
                            }))
                            .child(env.t(StringKey::OtLookAtProposal)),
                    )
                }),
        );
    }

    // Row actions: Send again + Copy address.
    col = col.child(
        div()
            .flex()
            .items_center()
            .gap_3()
            .when(can_resend, |el| {
                el.child(
                    div()
                        .id(("attendee-remind", idx))
                        .debug_selector(move || format!("attendee-remind-{idx}"))
                        .cursor_pointer()
                        .fs_xs()
                        .text_color(rgb(p.accent))
                        .on_click(cx.listener(move |ed, _, window, cx| {
                            ed.resend_to_guest(&email_resend, window, cx);
                        }))
                        .child(env.t(StringKey::OtSendAgainShort)),
                )
            })
            .child(
                div()
                    .id(("attendee-copy", idx))
                    .debug_selector(move || format!("attendee-copy-{idx}"))
                    .cursor_pointer()
                    .fs_xs()
                    .text_color(rgb(if is_copied { p.success } else { p.text3 }))
                    .on_click(cx.listener(move |ed, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(email_copy.clone()));
                        ed.set_copied_guest(Some(email_copy.clone()), cx);
                    }))
                    .child(if is_copied {
                        env.t(StringKey::OtCopied)
                    } else {
                        env.t(StringKey::OtCopyAddress)
                    }),
            ),
    );

    Some(col)
}
