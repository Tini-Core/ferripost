//! The incoming iMIP invitation card:
//! the `REQUEST`/`CANCEL` card inside an email thread with detail rows, the
//! answer bar (Accept / Maybe / Decline / Propose) and the 10-second live undo
//! countdown banner.

use std::rc::Rc;
use std::time::Duration;

use chrono::Timelike;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Window, div, px, rgb};

use crate::calendar_ui::card_text::{
    CardKind, JoinUrlHandler, card_kind, card_note, card_note_with_action, day_strip,
    detail_rows_with_join, given_answer, header_line, organizer_name, seconds_left, state_line,
    week_strip,
};
use crate::calendar_ui::types::{InvitationMethod, InvitationState, InvitationView, RsvpPartstat};
use crate::reader::ReaderEnv;

/// An invitation-card callback passing an answer.
pub type AnswerHandler = Rc<dyn Fn(RsvpPartstat, &mut Window, &mut App)>;
/// A card callback passing an invitation ID.
pub type InviteIdHandler = Rc<dyn Fn(i64, &mut Window, &mut App)>;
/// A card callback passing a thread key (e.g. jump to newer invitation email).
pub type ThreadKeyHandler = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The incoming invitation card (`InvitationCard`).
pub struct InvitationCard {
    env: ReaderEnv,
    inv: InvitationView,
    changing: bool,
    proposing: bool,
    busy: bool,
    /// The "More ▾" menu is open.
    more_open: bool,
    /// Live clock override updated by the 1s countdown loop (None keeps deterministic `env.now`).
    live_now_ms: Option<i64>,
    _countdown_task: Option<gpui::Task<()>>,
    /// Propose-form draft fields.
    propose_date: String,
    propose_start: String,
    propose_end: String,
    propose_comment: String,
    propose_focus: gpui::FocusHandle,
    on_answer: Option<AnswerHandler>,
    on_undo: Option<InviteIdHandler>,
    on_send_now: Option<InviteIdHandler>,
    on_open_event: Option<InviteIdHandler>,
    on_propose: Option<InviteIdHandler>,
    on_remove_cancelled: Option<InviteIdHandler>,
    on_join: Option<JoinUrlHandler>,
    on_open_newer: Option<ThreadKeyHandler>,
    on_retry_reply: Option<AnswerHandler>,
    on_pending_expired: Option<PendingExpiredHandler>,
}

type PendingExpiredHandler = Rc<dyn Fn(i64, &mut App)>;

impl InvitationCard {
    pub fn new(env: ReaderEnv, inv: InvitationView, cx: &mut Context<Self>) -> Self {
        // Pre-fill the propose form from the invitation's current time.
        let (propose_date, propose_start, propose_end) = match (inv.start_utc, inv.end_utc) {
            (Some(s), Some(e)) => {
                let fmt = |ms: i64| {
                    chrono::DateTime::from_timestamp_millis(ms)
                        .map(|dt| dt.with_timezone(&chrono::Local))
                };
                match (fmt(s), fmt(e)) {
                    (Some(s), Some(e)) => (
                        s.date_naive().to_string(),
                        format!("{:02}:{:02}", s.hour(), s.minute()),
                        format!("{:02}:{:02}", e.hour(), e.minute()),
                    ),
                    _ => (String::new(), String::new(), String::new()),
                }
            }
            _ => (String::new(), String::new(), String::new()),
        };
        let mut card = Self {
            env,
            inv,
            changing: false,
            proposing: false,
            busy: false,
            more_open: false,
            live_now_ms: None,
            _countdown_task: None,
            propose_date,
            propose_start,
            propose_end,
            propose_comment: String::new(),
            propose_focus: cx.focus_handle(),
            on_answer: None,
            on_undo: None,
            on_send_now: None,
            on_open_event: None,
            on_propose: None,
            on_remove_cancelled: None,
            on_join: None,
            on_open_newer: None,
            on_retry_reply: None,
            on_pending_expired: None,
        };
        card.start_countdown_if_pending(cx);
        card
    }

    fn start_countdown_if_pending(&mut self, cx: &mut Context<Self>) {
        let Some(sends_at) = self.inv.pending.as_ref().map(|p| p.sends_at) else {
            self._countdown_task = None;
            self.live_now_ms = None;
            return;
        };
        let inv_id = self.inv.id;
        let initial_now = self.env.now.timestamp_millis();
        let initial_secs = seconds_left(Some(sends_at), initial_now);
        if initial_secs == 0 {
            return;
        }
        let mut last_secs = initial_secs;
        let started_wall = std::time::Instant::now();
        self._countdown_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let elapsed_ms = started_wall.elapsed().as_millis() as i64;
                let now_ms = initial_now.saturating_add(elapsed_ms);
                let secs = seconds_left(Some(sends_at), now_ms);
                let done = now_ms >= sends_at;
                if secs != last_secs || done {
                    last_secs = secs;
                    let keep = this
                        .update(cx, |card, cx| {
                            card.live_now_ms = Some(now_ms);
                            cx.notify();
                            if done && let Some(cb) = card.on_pending_expired.clone() {
                                cb(inv_id, cx);
                            }
                        })
                        .is_ok();
                    if !keep || done {
                        break;
                    }
                }
            }
        }));
    }

    pub fn on_remove_cancelled(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_remove_cancelled = Some(Rc::new(f));
        self
    }

    pub fn on_join(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_join = Some(Rc::new(f));
        self
    }

    pub fn on_open_newer(mut self, f: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_newer = Some(Rc::new(f));
        self
    }

    pub fn on_retry_reply(
        mut self,
        f: impl Fn(RsvpPartstat, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_retry_reply = Some(Rc::new(f));
        self
    }

    pub fn on_pending_expired(mut self, f: impl Fn(i64, &mut App) + 'static) -> Self {
        self.on_pending_expired = Some(Rc::new(f));
        self
    }

    pub fn on_answer(mut self, f: impl Fn(RsvpPartstat, &mut Window, &mut App) + 'static) -> Self {
        self.on_answer = Some(Rc::new(f));
        self
    }

    pub fn on_undo(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_undo = Some(Rc::new(f));
        self
    }

    pub fn on_send_now(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_send_now = Some(Rc::new(f));
        self
    }

    pub fn on_open_event(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_event = Some(Rc::new(f));
        self
    }

    pub fn on_propose(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_propose = Some(Rc::new(f));
        self
    }

    pub fn set_changing(&mut self, changing: bool, cx: &mut Context<Self>) {
        self.changing = changing;
        cx.notify();
    }

    pub fn set_proposing(&mut self, proposing: bool, cx: &mut Context<Self>) {
        self.proposing = proposing;
        cx.notify();
    }

    /// Toggle the "More ▾" menu.
    pub fn toggle_more(&mut self, cx: &mut Context<Self>) {
        self.more_open = !self.more_open;
        cx.notify();
    }

    /// Whether the "More ▾" menu is open (for tests).
    pub fn more_open(&self) -> bool {
        self.more_open
    }

    /// Whether the propose form is showing (for tests).
    pub fn proposing(&self) -> bool {
        self.proposing
    }

    /// The propose-new-time form (`ProposeForm`): a date, start/end time and an
    /// optional comment; Send proposes, Cancel returns to the answer row.
    fn propose_form(&self, cx: &mut Context<Self>, p: &crate::theme::Palette) -> Div {
        let env = &self.env;
        let on_propose = self.on_propose.clone();
        let id = self.inv.id;
        let field = |value: &str, placeholder: &str| {
            div()
                .flex_1()
                .px_2()
                .py_1p5()
                .rounded_md()
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.raised))
                .text_sm()
                .text_color(rgb(if value.is_empty() { p.text3 } else { p.text }))
                .child(if value.is_empty() {
                    placeholder.to_owned()
                } else {
                    value.to_owned()
                })
        };
        div()
            .debug_selector(|| "propose-form".into())
            .flex()
            .flex_col()
            .gap_2()
            .mt_3()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.hover))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(env.t(StringKey::IcMenuPropose)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(field(&self.propose_date, "YYYY-MM-DD"))
                    .child(field(&self.propose_start, "HH:mm"))
                    .child(field(&self.propose_end, "HH:mm")),
            )
            .child(
                div()
                    .id("propose-comment")
                    .debug_selector(|| "propose-comment".into())
                    .track_focus(&self.propose_focus)
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_click(cx.listener(|this, _, window, _| {
                        window.focus(&this.propose_focus);
                    }))
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                        if crate::keyboard::edit_form_field(&mut this.propose_comment, event, cx) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(field(&self.propose_comment, env.t(StringKey::IvOptional))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("propose-send")
                            .debug_selector(|| "propose-send".into())
                            .cursor_pointer()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .bg(rgb(p.accent))
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                                this.set_proposing(false, cx);
                                if let Some(cb) = &on_propose {
                                    cb(id, window, cx);
                                }
                            }))
                            .child(env.t(StringKey::OtSendProposal)),
                    )
                    .child(
                        div()
                            .id("propose-cancel")
                            .debug_selector(|| "propose-cancel".into())
                            .cursor_pointer()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_proposing(false, cx);
                            }))
                            .child(env.t(StringKey::Cancel)),
                    ),
            )
    }

    /// The kind badge of this card.
    pub fn kind(&self) -> CardKind {
        card_kind(&self.inv)
    }
}

impl gpui::Render for InvitationCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.env.clone();
        let p = env.palette();
        let inv = self.inv.clone();
        let kind = card_kind(&inv);
        let given = given_answer(&inv);
        let organizer = organizer_name(&env, &inv);
        let title = inv
            .summary
            .clone()
            .unwrap_or_else(|| env.t(StringKey::IcUntitled).to_owned());
        let struck = inv.method == InvitationMethod::Cancel || inv.outdated;
        let actionable = inv.method == InvitationMethod::Request && !inv.outdated;
        let pending = inv.pending.is_some();
        let show_bar =
            actionable && !pending && !self.proposing && (given.is_none() || self.changing);
        let now_ms = self
            .live_now_ms
            .unwrap_or_else(|| env.now.timestamp_millis());
        let secs = seconds_left(inv.pending.as_ref().map(|p| p.sends_at), now_ms);

        // Pending undo banner (10-second live countdown).
        let pending_banner = inv.pending.as_ref().map(|pend| {
            let held_key = match pend.partstat {
                RsvpPartstat::Accepted => StringKey::IcHeldAccepted,
                RsvpPartstat::Tentative => StringKey::IcHeldMaybe,
                RsvpPartstat::Declined => StringKey::IcHeldDeclined,
            };
            let goes_key = if inv.server_handles_reply {
                StringKey::IcHeldApplies
            } else {
                StringKey::IcHeldGoes
            };
            let on_undo = self.on_undo.clone();
            let on_send_now = self.on_send_now.clone();
            let id = inv.id;
            div()
                .id("inv-pending")
                .debug_selector(|| "inv-pending".into())
                .flex()
                .items_center()
                .gap_2()
                .mt_2()
                .px_2()
                .py_1p5()
                .rounded_md()
                .bg(rgb(p.warning_subtle))
                .child(div().text_xs().child("🕐"))
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(rgb(p.text2))
                        .child(format!(
                            "{} · {}",
                            env.t(held_key),
                            env.fmt(goes_key, &[("s", &secs.to_string())])
                        )),
                )
                .child(
                    div()
                        .id("inv-undo")
                        .debug_selector(|| "inv-undo".into())
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.accent))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_undo {
                                cb(id, window, cx);
                            }
                        }))
                        .child(env.t(StringKey::IcUndo)),
                )
                .child(
                    div()
                        .id("inv-send-now")
                        .debug_selector(|| "inv-send-now".into())
                        .cursor_pointer()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_send_now {
                                cb(id, window, cx);
                            }
                        }))
                        .child(env.t(StringKey::IcSendNow)),
                )
        });

        // The answered state line.
        let answered_line =
            (actionable && given.is_some() && !pending && !self.changing && !self.proposing).then(
                || {
                    let g = given.unwrap_or(RsvpPartstat::Tentative);
                    let you_key = match g {
                        RsvpPartstat::Accepted => StringKey::IcYouAccepted,
                        RsvpPartstat::Tentative => StringKey::IcYouMaybe,
                        RsvpPartstat::Declined => StringKey::IcYouDeclined,
                    };
                    let mut text = env.t(you_key).to_owned();
                    if g == RsvpPartstat::Declined {
                        text += &format!(" · {}", env.t(StringKey::IcMovedToDeclined));
                    } else if let Some(local) = &inv.local_event {
                        let where_ = env.fmt(
                            StringKey::IcInCalendar,
                            &[("calendar", &local.calendar_name)],
                        );
                        text += &format!(" · {where_}");
                    }
                    state_line("✓", &text, p)
                },
            );

        // CANCEL removal state line.
        let cancel_line = (inv.method == InvitationMethod::Cancel && !inv.outdated).then(|| {
            if inv.state == InvitationState::Removed {
                state_line("✓", env.t(StringKey::IcCanceledRemoved), p)
            } else if let Some(local) = &inv.local_event {
                let text = env.fmt(
                    StringKey::IcCanceledStill,
                    &[("calendar", &local.calendar_name)],
                );
                let on_rm = self.on_remove_cancelled.clone();
                let id = inv.id;
                let busy = self.busy;
                state_line("ℹ", &text, p).child(
                    div()
                        .id("inv-cancel-remove")
                        .debug_selector(|| "inv-cancel-remove".into())
                        .cursor_pointer()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.danger))
                        .when(busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                            if let Some(cb) = &on_rm {
                                cb(id, window, cx);
                            }
                        }))
                        .child(env.t(StringKey::IcCanceledRemove)),
                )
            } else {
                state_line("ℹ", env.t(StringKey::IcCanceledNotThere), p)
            }
        });

        // REPLY status state line.
        let reply_line = (inv.method == InvitationMethod::Reply)
            .then(|| {
                inv.reply.as_ref().map(|reply| {
                    let applied = inv.state == InvitationState::ReplyApplied;
                    let icon = if applied { "✓" } else { "ℹ" };
                    let who = reply.name.as_deref().unwrap_or(&reply.email);
                    let verb = match RsvpPartstat::parse(&reply.partstat) {
                        Some(RsvpPartstat::Accepted) => {
                            env.fmt(StringKey::IcReplyAccepted, &[("name", who)])
                        }
                        Some(RsvpPartstat::Tentative) => {
                            env.fmt(StringKey::IcReplyMaybe, &[("name", who)])
                        }
                        Some(RsvpPartstat::Declined) | None => {
                            env.fmt(StringKey::IcReplyDeclined, &[("name", who)])
                        }
                    };
                    let status = env.t(if applied {
                        StringKey::IcReplyApplied
                    } else {
                        StringKey::IcReplyIgnored
                    });
                    let mut line = state_line(icon, &format!("{verb} · {status}"), p);
                    if let Some(local) = &inv.local_event
                        && let Some(on_open) = self.on_open_event.clone()
                    {
                        let oid = local.object_id;
                        line = line.child(
                            div()
                                .id("inv-reply-open")
                                .debug_selector(|| "inv-reply-open".into())
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    on_open(oid, window, cx);
                                }))
                                .child(env.t(StringKey::IcOpenInCalendar)),
                        );
                    }
                    line
                })
            })
            .flatten();

        // Notes/warnings.
        let mut notes: Vec<Div> = Vec::new();
        if !inv.time_zone_known {
            notes.push(card_note(env.t(StringKey::IcZoneUnknown), true, p));
        }
        if inv.sender_mismatch {
            notes.push(card_note(
                &env.fmt(StringKey::IcMismatch, &[("organizer", &organizer)]),
                true,
                p,
            ));
        }
        if inv.series_missing && actionable {
            notes.push(card_note(
                &env.fmt(StringKey::IcSeriesMissing, &[("organizer", &organizer)]),
                false,
                p,
            ));
        }
        if inv.needs_new_answer && actionable {
            let key = if inv.auto_applied {
                StringKey::IcTimeChanged
            } else {
                StringKey::IcTimeChangedAsk
            };
            notes.push(card_note(
                &env.fmt(key, &[("organizer", &organizer)]),
                false,
                p,
            ));
        }
        if inv.outdated && inv.method == InvitationMethod::Request {
            let text = match inv.newer.as_ref().and_then(|n| n.received_at) {
                Some(at) => {
                    let date = chrono::DateTime::from_timestamp_millis(at)
                        .map(|dt| {
                            crate::calendar_ui::format::medium_date(
                                env.lang,
                                dt.with_timezone(&chrono::Local).date_naive(),
                            )
                        })
                        .unwrap_or_default();
                    env.fmt(StringKey::IcOutdated, &[("date", &date)])
                }
                None => env.t(StringKey::IcOutdatedPlain).to_owned(),
            };
            if let Some(newer) = &inv.newer
                && !newer.thread_key.is_empty()
            {
                let tk = newer.thread_key.clone();
                let on_newer = self.on_open_newer.clone();
                let btn = div()
                    .id("inv-go-newer")
                    .debug_selector(|| "inv-go-newer".into())
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.accent))
                    .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                        if let Some(cb) = &on_newer {
                            cb(&tk, window, cx);
                        }
                    }))
                    .child(env.t(StringKey::IcGoToNewer))
                    .into_any_element();
                notes.push(card_note_with_action(&text, false, btn, p));
            } else {
                notes.push(card_note(&text, false, p));
            }
        }
        if let Some(err) = &inv.answer_error
            && !pending
        {
            notes.push(card_note(
                &env.fmt(StringKey::IcAnswerFailed, &[("reason", err)]),
                true,
                p,
            ));
        }
        if let Some(rerr) = &inv.reply_error
            && let Some(g) = given
            && !pending
        {
            let detail: Vec<&str> = [rerr.code.as_deref(), rerr.reason.as_deref()]
                .into_iter()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .collect();
            let msg = if !detail.is_empty() {
                let reason = detail.join(" ");
                let key = if rerr.rejected {
                    StringKey::IcReplyFailed
                } else {
                    StringKey::IcReplyNotSent
                };
                env.fmt(key, &[("reason", &reason), ("organizer", &organizer)])
            } else {
                env.fmt(
                    StringKey::IcReplyFailedNoReason,
                    &[("organizer", &organizer)],
                )
            };
            let on_retry = self
                .on_retry_reply
                .clone()
                .or_else(|| self.on_answer.clone());
            let busy_retry = self.busy;
            let btn = div()
                .id("inv-retry-reply")
                .debug_selector(|| "inv-retry-reply".into())
                .cursor_pointer()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.accent))
                .when(busy_retry, |el| el.opacity(0.5))
                .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                    if let Some(cb) = &on_retry {
                        cb(g, window, cx);
                    }
                }))
                .child(env.t(StringKey::IcTryAgain))
                .into_any_element();
            notes.push(card_note_with_action(&msg, true, btn, p));
        }

        // Answer bar.
        let on_answer = self.on_answer.clone();
        let busy = self.busy;
        let can_propose = inv.can_propose;
        let answer_bar = show_bar.then(|| {
            let mk = |label: &'static str, partstat: RsvpPartstat, id: &'static str| {
                let on_answer = on_answer.clone();
                div()
                    .id(id)
                    .debug_selector(|| id.into())
                    .cursor_pointer()
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .when(busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                        if let Some(cb) = &on_answer {
                            cb(partstat, window, cx);
                        }
                    }))
                    .child(label)
            };
            div()
                .debug_selector(|| "inv-acts".into())
                .flex()
                .items_center()
                .gap_2()
                .mt_3()
                .child(mk(
                    env.t(StringKey::IcAccept),
                    RsvpPartstat::Accepted,
                    "inv-accept",
                ))
                .child(mk(
                    env.t(StringKey::IcMaybe),
                    RsvpPartstat::Tentative,
                    "inv-maybe",
                ))
                .child(mk(
                    env.t(StringKey::IcDecline),
                    RsvpPartstat::Declined,
                    "inv-decline",
                ))
                .when(can_propose, |el| {
                    el.child(
                        div()
                            .id("inv-propose")
                            .debug_selector(|| "inv-propose".into())
                            .cursor_pointer()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgb(p.accent))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_proposing(true, cx);
                            }))
                            .child(env.t(StringKey::IcMenuPropose)),
                    )
                })
        });

        div()
            .id("invitation-card")
            .debug_selector(|| "invitation-card".into())
            .flex()
            .flex_col()
            .w_full()
            .px_4()
            .py_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .when(struck, |el| el.opacity(0.7))
            .child(
                div()
                    .debug_selector(|| "inv-top".into())
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .debug_selector(|| "inv-title".into())
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .when(struck, |el| el.line_through())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "inv-sub".into())
                                    .text_sm()
                                    .text_color(rgb(p.text3))
                                    .child(header_line(&env, &inv)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .debug_selector(|| "inv-kind".into())
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.accent))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .rounded_sm()
                                    .px_1p5()
                                    .py_0p5()
                                    .child(env.t(kind.label_key())),
                            )
                            .child(
                                div()
                                    .id("inv-more")
                                    .debug_selector(|| "inv-more".into())
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.text3))
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .rounded_sm()
                                    .px_1p5()
                                    .py_0p5()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_more(cx);
                                    }))
                                    .child(format!("{} ▾", env.t(StringKey::IcMore))),
                            ),
                    ),
            )
            .child(detail_rows_with_join(&env, &inv, self.on_join.clone(), p))
            // The user's hours/days around the event (availability strip).
            .when_some(inv.day.clone(), |el, day| {
                el.child(day_strip(&env, &day, p))
            })
            .when_some(inv.week.clone(), |el, week| {
                el.child(week_strip(&env, &week, p))
            })
            .children(notes)
            .when_some(pending_banner, |el, b| el.child(b))
            .when_some(answer_bar, |el, bar| el.child(bar))
            .when_some(answered_line, |el, l| el.child(l))
            .when_some(cancel_line, |el, l| el.child(l))
            .when_some(reply_line, |el, l| el.child(l))
            // The "More ▾" menu.
            .when(self.more_open, |el| {
                let on_open_event = self.on_open_event.clone();
                let local_id = inv.local_event.as_ref().map(|e| e.object_id);
                let can_propose = inv.can_propose;
                el.child(
                    div()
                        .debug_selector(|| "inv-more-menu".into())
                        .flex()
                        .flex_col()
                        .mt_2()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .child({
                            div()
                                .id("inv-more-propose")
                                .debug_selector(|| "inv-more-propose".into())
                                .cursor_pointer()
                                .px_3()
                                .py_1p5()
                                .text_sm()
                                .text_color(rgb(if can_propose { p.text } else { p.text3 }))
                                .when(can_propose, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.more_open = false;
                                        this.set_proposing(true, cx);
                                    }))
                                })
                                .child(env.t(StringKey::IcMenuPropose))
                        })
                        .when_some(local_id, |el, oid| {
                            let on_open_event = on_open_event.clone();
                            el.child(
                                div()
                                    .id("inv-more-open")
                                    .debug_selector(|| "inv-more-open".into())
                                    .cursor_pointer()
                                    .px_3()
                                    .py_1p5()
                                    .text_sm()
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(
                                        move |this, _: &gpui::ClickEvent, window, cx| {
                                            this.more_open = false;
                                            if let Some(cb) = &on_open_event {
                                                cb(oid, window, cx);
                                            }
                                        },
                                    ))
                                    .child(env.t(StringKey::IcOpenInCalendar)),
                            )
                        }),
                )
            })
            // The propose-new-time form takes the place of the answer row.
            .when(self.proposing, |el| el.child(self.propose_form(cx, p)))
            .text_color(rgb(p.text))
    }
}
