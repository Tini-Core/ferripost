//! The card of an invitation, its cancellation, or a guest's answer.

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::Answer;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Corner, Div, FontWeight, HighlightStyle, Window, anchored, deferred, div,
    px, rgb,
};

use super::parts::{
    BadgeTone, ButtonTone, actions, badge, button, frame, heading, labelled, link, look, note,
    rich, small_icon, state_line, strong, tell, top,
};
use super::propose_form::ProposeForm;
use super::strips::{StripEvent, day_strip, week_strip};
use super::text::{
    CardKind, answer_as_note, answer_word, answered_line, card_kind, change_words, date_and_time,
    given_answer, header_line, held_toast, organizer_name, other_answers, reply_failed, tell_line,
    title,
};
use super::{InvitationCard, InvitationEvent};
use crate::calendar_ui::format::{full_day, meeting_day, proposed_when};
use crate::calendar_ui::named_id;
use crate::calendar_ui::types::{InvitationMethod, InvitationState, RsvpPartstat};
use crate::icons::IconKind;
use crate::type_scale::TypeScale as _;

const COMMENT_HEIGHT: f32 = 48.;

type MenuAction = Box<dyn Fn(&mut InvitationCard, &mut Context<InvitationCard>)>;

/// An entry of the More menu.
struct MenuEntry {
    label: String,
    checked: bool,
    enabled: bool,
    hint: Option<&'static str>,
    /// The title of the group that starts here.
    group: Option<&'static str>,
    /// A line above.
    separated: bool,
    run: MenuAction,
}

impl MenuEntry {
    fn new(
        label: impl Into<String>,
        run: impl Fn(&mut InvitationCard, &mut Context<InvitationCard>) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            checked: false,
            enabled: true,
            hint: None,
            group: None,
            separated: false,
            run: Box::new(run),
        }
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    fn separated(mut self) -> Self {
        self.separated = true;
        self
    }
}

impl InvitationCard {
    pub(super) fn request_card(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let env = &self.env;
        let inv = &self.inv;
        let kind = card_kind(inv);
        let given = given_answer(inv);
        let tone = match kind {
            _ if given.is_some() => BadgeTone::Filled,
            CardKind::Canceled => BadgeTone::Filled,
            CardKind::Update => BadgeTone::Accent,
            _ => BadgeTone::Quiet,
        };
        let crossed_out = inv.method == InvitationMethod::Cancel || inv.outdated;
        let head = heading(
            env,
            None,
            title(env, inv),
            Some(header_line(env, inv)),
            crossed_out,
        );
        let answerable = inv.method == InvitationMethod::Request && !inv.outdated;
        let settled = inv.pending.is_none() && self.form.is_none();
        let asks = answerable && settled && (given.is_none() || self.changing);
        let strip = (answerable && inv.pending.is_none() && (asks || inv.needs_new_answer))
            .then(|| self.strip())
            .flatten();
        let card = frame(env, "invitation-card")
            .child(top(head).child(badge(env, kind.label_key(), tone)))
            .child(self.detail_rows(window, cx))
            .children(strip)
            .children(self.notes_on_state(answerable, given, cx));
        let card = match (&self.form, &inv.pending) {
            (Some(_), _) => card.child(self.propose_form(cx)),
            (None, Some(_)) => card.child(self.held_line(cx)),
            (None, None) if asks => card.children(self.answer_bar(cx)),
            (None, None) => card.children(
                given
                    .filter(|_| answerable)
                    .map(|given| self.given_line(given, cx)),
            ),
        };
        match inv.method {
            InvitationMethod::Cancel if !inv.outdated => card.child(self.cancelled_line(cx)),
            InvitationMethod::Reply => card.children(self.reply_line(cx)),
            _ => card,
        }
    }

    fn strip(&self) -> Option<Div> {
        let (env, inv) = (&self.env, &self.inv);
        if let Some(week) = &inv.week {
            return week_strip(env, week);
        }
        let start_utc = inv.start_utc?;
        let event = StripEvent {
            start_utc,
            end_utc: inv.end_utc.unwrap_or(start_utc),
            title: inv.summary.as_deref(),
            was: None,
            proposed: false,
        };
        Some(day_strip(env, inv.day.as_ref()?, &event))
    }

    /// What is special about this invitation or went wrong.
    fn notes_on_state(
        &self,
        answerable: bool,
        given: Option<RsvpPartstat>,
        cx: &Context<Self>,
    ) -> Vec<Div> {
        let (env, inv) = (&self.env, &self.inv);
        let organizer = organizer_name(env, inv);
        let organizer = [("organizer", organizer.as_str())];
        let settled = inv.pending.is_none();
        let mut notes = Vec::new();
        if !inv.time_zone_known {
            notes.push(note(env, true, env.t(StringKey::IcZoneUnknown), None));
        }
        if inv.sender_unverified
            && !inv.outdated
            && inv.local_event.is_some()
            && inv.state != InvitationState::Removed
        {
            let text = env.fmt(StringKey::IcCanceledUnverified, &organizer);
            notes.push(note(env, true, text, None));
        } else if inv.sender_mismatch {
            let text = env.fmt(StringKey::IcMismatch, &organizer);
            notes.push(note(env, true, text, None));
        }
        if inv.series_missing && answerable {
            let text = env.fmt(StringKey::IcSeriesMissing, &organizer);
            notes.push(note(env, false, text, None));
        }
        if inv.needs_new_answer && answerable {
            let key = if inv.auto_applied {
                StringKey::IcTimeChanged
            } else {
                StringKey::IcTimeChangedAsk
            };
            notes.push(note(env, false, env.fmt(key, &organizer), None));
        }
        if inv.outdated && inv.method == InvitationMethod::Request {
            notes.push(self.outdated_note(cx));
        }
        if settled && !inv.occurrence_answers.is_empty() {
            notes.push(note(env, false, other_answers(env, inv), None));
        }
        if let Some(reason) = inv.answer_error.as_ref().filter(|_| settled) {
            let text = env.fmt(StringKey::IcAnswerFailed, &[("reason", reason)]);
            notes.push(note(env, true, text, None));
        }
        if let Some((text, given)) = reply_failed(env, inv).zip(given).filter(|_| settled) {
            let again = link(env, "inv-retry", env.t(StringKey::IcTryAgain), !self.busy)
                .on_click(self.ask(InvitationEvent::Retry(inv.id, given), cx));
            notes.push(note(env, true, text, Some(again.into_any_element())));
        }
        if answerable && inv.local_event.is_none() && inv.suggested_calendar_id.is_none() {
            notes.push(note(env, true, env.t(StringKey::IcNoCalendar), None));
        }
        if let Some(proposal) = inv
            .my_proposal
            .as_ref()
            .filter(|_| settled && self.form.is_none())
        {
            let time = proposed_when(proposal.start_utc, proposal.end_utc, env.lang);
            let label = env.fmt(StringKey::OtProposedLabel, &[("time", &time)]);
            let sent = env.fmt(
                StringKey::OtProposalSent,
                &[
                    ("name", organizer[0].1),
                    ("date", &date_and_time(env, proposal.at)),
                ],
            );
            let text = rich(&[
                (&label, strong(env)),
                (&format!(" · {sent}"), HighlightStyle::default()),
            ]);
            notes.push(state_line(env, IconKind::Clock, text, Vec::new()));
        }
        notes
    }

    fn outdated_note(&self, cx: &Context<Self>) -> Div {
        let env = &self.env;
        let newer = self.inv.newer.as_ref();
        let received = newer
            .and_then(|newer| chrono::DateTime::from_timestamp_millis(newer.received_at?))
            .map(|at| at.with_timezone(&chrono::Local).date_naive());
        let text = match received {
            Some(day) => env.fmt(StringKey::IcOutdated, &[("date", &full_day(env.lang, day))]),
            None => env.t(StringKey::IcOutdatedPlain).to_owned(),
        };
        let action = newer.map(|newer| {
            let event = InvitationEvent::OpenThread(newer.thread_key.clone());
            link(env, "inv-newer", env.t(StringKey::IcGoToNewer), true)
                .on_click(self.go(event, cx))
                .into_any_element()
        });
        note(env, false, text, action)
    }

    /// "Accepted · reply goes out in 9 s", with Undo.
    pub(super) fn held_line(&self, cx: &Context<Self>) -> Div {
        let (env, inv) = (&self.env, &self.inv);
        let Some(pending) = &inv.pending else {
            return div();
        };
        let mut rest = String::new();
        if let Some(one) = &pending.occurrence {
            let day = meeting_day(one, env.lang);
            rest = format!(" · {}", env.fmt(StringKey::IcOnlyDate, &[("date", &day)]));
        }
        let key = if self.options.silent || inv.server_handles_reply {
            StringKey::IcHeldApplies
        } else {
            StringKey::IcHeldGoes
        };
        rest = format!("{rest} · {}", env.fmt(key, &[("s", &self.seconds())]));
        let text = rich(&[
            (env.t(answer_word(pending.partstat)), strong(env)),
            (&rest, HighlightStyle::default()),
        ]);
        state_line(env, IconKind::Clock, text, self.undo_actions(cx))
    }

    pub(super) fn undo_actions(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let env = &self.env;
        let id = self.inv.id;
        [
            ("inv-undo", StringKey::IcUndo, InvitationEvent::Undo(id)),
            (
                "inv-send-now",
                StringKey::IcSendNow,
                InvitationEvent::SendNow(id),
            ),
        ]
        .map(|(name, key, event)| {
            link(env, name, env.t(key), !self.busy)
                .on_click(self.ask(event, cx))
                .into_any_element()
        })
        .into()
    }

    pub(super) fn open_event_link(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let env = &self.env;
        let event = self.open_event()?;
        Some(
            link(env, "inv-open", env.t(StringKey::IcOpenInCalendar), true)
                .on_click(self.go(event, cx))
                .into_any_element(),
        )
    }

    /// Where the answer stands, and how to change it.
    fn given_line(&self, given: RsvpPartstat, cx: &Context<Self>) -> Div {
        let (env, inv) = (&self.env, &self.inv);
        let text = if inv.auto_applied && !inv.changes.is_empty() {
            let what = change_words(env, &inv.changes, true);
            env.fmt(StringKey::IcNoNewAnswer, &[("what", &what)])
        } else {
            answered_line(env, inv, given)
        };
        let mut links: Vec<AnyElement> = Vec::new();
        if given != RsvpPartstat::Declined {
            links.extend(self.open_event_link(cx));
        } else if inv.declined_id.is_some() {
            let show = link(env, "inv-declined", env.t(StringKey::IcShowDeclined), true)
                .on_click(self.go(InvitationEvent::ShowDeclined, cx));
            links.push(show.into_any_element());
        }
        let change = link(env, "inv-change", env.t(StringKey::IcChangeAnswer), true)
            .on_click(self.change(|card, _| card.changing = true, cx));
        links.push(change.into_any_element());
        if inv.can_propose {
            let propose = link(env, "inv-propose", env.t(StringKey::OtPropose), true)
                .on_click(self.change(Self::open_form, cx));
            links.push(propose.into_any_element());
        }
        state_line(env, IconKind::Check, text, links)
    }

    fn cancelled_line(&self, cx: &Context<Self>) -> Div {
        let (env, inv) = (&self.env, &self.inv);
        let text = match &inv.local_event {
            _ if inv.state == InvitationState::Removed => {
                env.t(StringKey::IcCanceledRemoved).to_owned()
            }
            Some(event) => env.fmt(
                StringKey::IcCanceledStill,
                &[("calendar", &event.calendar_name)],
            ),
            None => env.t(StringKey::IcCanceledNotThere).to_owned(),
        };
        let can_remove = inv.local_event.is_some() && inv.state != InvitationState::Removed;
        let remove = can_remove.then(|| {
            button(
                env,
                "inv-remove",
                env.t(if inv.sender_unverified {
                    StringKey::IcCanceledRemoveAnyway
                } else {
                    StringKey::IcCanceledRemove
                }),
                ButtonTone::Plain,
                !self.busy,
            )
            .on_click(self.ask(
                InvitationEvent::RemoveCancelled {
                    invitation: inv.id,
                    accept_unverified: inv.sender_unverified,
                },
                cx,
            ))
            .into_any_element()
        });
        state_line(env, IconKind::Info, text, remove.into_iter().collect())
    }

    /// A guest answered an invitation of the user.
    fn reply_line(&self, cx: &Context<Self>) -> Option<Div> {
        let (env, inv) = (&self.env, &self.inv);
        let reply = inv.reply.as_ref()?;
        let name = reply.name.as_deref().unwrap_or(&reply.email);
        let who = match RsvpPartstat::parse(&reply.partstat) {
            Some(answer) => env.fmt(
                match answer {
                    RsvpPartstat::Accepted => StringKey::IcReplyAccepted,
                    RsvpPartstat::Tentative => StringKey::IcReplyMaybe,
                    RsvpPartstat::Declined => StringKey::IcReplyDeclined,
                },
                &[("name", name)],
            ),
            None => name.to_owned(),
        };
        let (icon, key) = match inv.state {
            InvitationState::ReplyApplied => (IconKind::Check, StringKey::IcReplyApplied),
            InvitationState::New => (IconKind::Info, StringKey::IcReplyUnverified),
            _ => (IconKind::Info, StringKey::IcReplyIgnored),
        };
        let text = rich(&[
            (&who, strong(env)),
            (&format!(" · {}", env.t(key)), HighlightStyle::default()),
        ]);
        let apply = (inv.state == InvitationState::New).then(|| {
            button(
                env,
                "inv-apply-reply",
                env.t(StringKey::IcReplyApply),
                ButtonTone::Plain,
                !self.busy,
            )
            .on_click(self.ask(InvitationEvent::ApplyReply(inv.id), cx))
            .into_any_element()
        });
        let links = apply.into_iter().chain(self.open_event_link(cx)).collect();
        Some(state_line(env, icon, text, links))
    }

    // ── Answering ───────────────────────────────────────────────────────

    /// What the buttons send, with what More was set to.
    pub(super) fn chosen_answer(&self, partstat: RsvpPartstat) -> Answer {
        let (inv, options) = (&self.inv, &self.options);
        let by_mail = !inv.server_handles_reply;
        Answer {
            partstat,
            comment: Some(options.comment.trim().to_owned())
                .filter(|text| options.comment_open && by_mail && !text.is_empty()),
            calendar_id: options
                .calendar_id
                .or(inv.suggested_calendar_id)
                .filter(|_| inv.local_event.is_none()),
            silent: options.silent && by_mail,
            occurrence: options.occurrence.clone(),
            answer_as: options.answer_as.clone(),
        }
    }

    fn answer(&mut self, partstat: RsvpPartstat, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let answer = self.chosen_answer(partstat);
        self.busy = true;
        self.changing = false;
        self.options.occurrence = None;
        cx.emit(InvitationEvent::Answer {
            invitation: self.inv.id,
            countdown: held_toast(&self.env, &self.inv, partstat, answer.silent),
            answer,
        });
    }

    pub(super) fn open_form(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = ProposeForm::new(&self.inv, self.env.lang, cx) {
            self.form = Some(form);
            self.ask_proposed_day(cx);
        }
    }

    pub(super) fn set_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.menu_open != open {
            self.menu_open = open;
            cx.notify();
        }
    }

    fn answer_bar(&self, cx: &Context<Self>) -> Vec<Div> {
        let (env, inv, options) = (&self.env, &self.inv, &self.options);
        let answers = [
            ("inv-accept", StringKey::IcAccept, RsvpPartstat::Accepted),
            ("inv-maybe", StringKey::IcMaybe, RsvpPartstat::Tentative),
            ("inv-decline", StringKey::IcDecline, RsvpPartstat::Declined),
        ]
        .map(|(name, key, partstat)| {
            button(env, name, env.t(key), ButtonTone::Plain, !self.busy)
                .flex_1()
                .flex_basis(px(0.))
                .justify_center()
                .min_w(px(88.))
                .max_w(px(180.))
                .on_click(self.change(move |card, cx| card.answer(partstat, cx), cx))
        });
        let open = self.menu_open;
        let more = div()
            .relative()
            .child(
                button(
                    env,
                    "inv-more",
                    env.t(StringKey::IcMore),
                    ButtonTone::Ghost,
                    true,
                )
                .child(small_icon(IconKind::Down, env.palette().text2))
                // While it is open, the press beside the menu closes it.
                .when(!open, |el| {
                    el.on_click(self.change(|card, cx| card.set_menu(true, cx), cx))
                }),
            )
            .when(open, |el| el.child(self.more_menu(cx)));
        let mut bar = vec![
            actions(env)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .flex_wrap()
                        .gap(px(8.))
                        .children(answers),
                )
                .child(more),
        ];
        if options.comment_open && !inv.server_handles_reply {
            let label = env.fmt(
                StringKey::IcCommentLabel,
                &[("organizer", &organizer_name(env, inv))],
            );
            let field = self.message_field(&options.comment, COMMENT_HEIGHT, cx);
            bar.push(labelled(env, label, field));
        }
        if let Some(one) = &options.occurrence {
            let day = meeting_day(one, env.lang);
            let whole = link(env, "inv-whole", env.t(StringKey::IcWholeSeries), true)
                .on_click(self.change(|card, _| card.options.occurrence = None, cx));
            bar.push(note(
                env,
                false,
                env.fmt(StringKey::IcOnlyNote, &[("date", &day)]),
                Some(whole.into_any_element()),
            ));
        }
        bar.extend(answer_as_note(env, inv, options).map(|text| note(env, false, text, None)));
        let keep = self.changing.then(|| {
            link(env, "inv-keep", env.t(StringKey::IcKeepAnswer), true)
                .on_click(self.change(|card, _| card.changing = false, cx))
        });
        bar.push(
            tell(env)
                .flex()
                .gap(px(6.))
                .child(div().flex_1().min_w_0().child(tell_line(env, inv, options)))
                .children(keep),
        );
        bar
    }

    fn menu_entries(&self) -> Vec<MenuEntry> {
        let (env, inv, options) = (&self.env, &self.inv, &self.options);
        let mut entries = Vec::new();
        if !inv.server_handles_reply {
            let silent = env.fmt(
                StringKey::IcMenuSilent,
                &[("organizer", &organizer_name(env, inv))],
            );
            entries.push(
                MenuEntry::new(silent, |card, _| card.options.silent = !card.options.silent)
                    .checked(options.silent),
            );
            entries.push(
                MenuEntry::new(env.t(StringKey::IcMenuComment), |card, _| {
                    card.options.comment_open = !card.options.comment_open;
                })
                .checked(options.comment_open),
            );
        }
        // Only the user's own addresses, and only when Ferripost answers.
        if let Some(own) = inv
            .answer_as
            .as_ref()
            .filter(|own| own.choices.len() > 1 && !inv.server_handles_reply)
        {
            let current = options.answer_as.as_ref().or(own.address.as_ref());
            for (i, address) in own.choices.iter().enumerate() {
                let picked = (own.address.as_ref() != Some(address)).then(|| address.clone());
                let mut entry = MenuEntry::new(address, move |card, _| {
                    card.options.answer_as.clone_from(&picked);
                })
                .checked(current == Some(address));
                entry.group = (i == 0).then(|| env.t(StringKey::IcMenuAnswerAs));
                entries.push(entry);
            }
        }
        if inv.local_event.is_none() && inv.calendars.len() > 1 {
            let chosen = options.calendar_id.or(inv.suggested_calendar_id);
            for (i, calendar) in inv.calendars.iter().enumerate() {
                let id = calendar.id;
                let mut entry = MenuEntry::new(&calendar.name, move |card, _| {
                    card.options.calendar_id = Some(id);
                })
                .checked(chosen == Some(id));
                entry.group = (i == 0).then(|| env.t(StringKey::IcMenuPutIn));
                entry.enabled = !calendar.read_only;
                entry.hint = calendar.read_only.then(|| env.t(StringKey::IcMenuReadOnly));
                entries.push(entry);
            }
        }
        if let Some(next) = &inv.next_occurrence {
            let day = meeting_day(&next.recurrence_id, env.lang);
            let id = next.recurrence_id.clone();
            let chosen = options.occurrence.as_ref() == Some(&id);
            entries.push(
                MenuEntry::new(
                    env.fmt(StringKey::IcMenuOnly, &[("date", &day)]),
                    move |card, _| {
                        card.options.occurrence = (!chosen).then(|| id.clone());
                    },
                )
                .checked(chosen)
                .separated(),
            );
        }
        if inv.can_propose {
            entries
                .push(MenuEntry::new(env.t(StringKey::IcMenuPropose), Self::open_form).separated());
        }
        if let Some(event) = self.open_event() {
            entries.push(MenuEntry::new(
                env.t(StringKey::IcOpenInCalendar),
                move |_, cx| cx.emit(event.clone()),
            ));
        }
        entries
    }

    fn more_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let env = &self.env;
        let look = look(env);
        let p = look.palette;
        let rows = self
            .menu_entries()
            .into_iter()
            .enumerate()
            .map(|(i, entry)| {
                let MenuEntry {
                    label,
                    checked,
                    enabled,
                    hint,
                    group,
                    separated,
                    run,
                } = entry;
                let line = || div().mt(px(5.)).border_t_1().border_color(rgb(p.border));
                let mark = div()
                    .flex_none()
                    .w(px(16.))
                    .children(checked.then(|| small_icon(IconKind::Check, p.text)));
                let row = div()
                    .id(named_id("inv-menu", i))
                    .debug_selector(move || format!("inv-menu-{i}"))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(7.))
                    .line_tight()
                    .child(mark)
                    .child(div().flex_1().min_w_0().child(label))
                    .children(hint.map(|hint| {
                        div()
                            .flex_none()
                            .fs_xs()
                            .text_color(rgb(p.text2))
                            .child(hint)
                    }))
                    .map(|el| {
                        if !enabled {
                            return el.text_color(rgb(p.text3));
                        }
                        el.cursor_pointer()
                            .hover(|el| el.bg(rgb(p.selected)))
                            .on_click(cx.listener(move |card, _, _, cx| {
                                card.set_menu(false, cx);
                                run(card, cx);
                                cx.notify();
                            }))
                    });
                div()
                    .children(group.map(|group| {
                        line()
                            .px(px(14.))
                            .pt(px(8.))
                            .pb(px(2.))
                            .fs_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text2))
                            .child(group)
                    }))
                    .when(separated, |el| el.child(line().pb(px(3.))))
                    .child(row)
            });
        let menu = look
            .popup()
            .debug_selector(|| "inv-menu".into())
            .min_w(px(280.))
            .max_w(px(420.))
            .py(px(6.))
            .fs_md()
            .text_color(rgb(p.text))
            .children(rows.collect::<Vec<_>>())
            .on_mouse_down_out(cx.listener(|card, _, _, cx| card.set_menu(false, cx)));
        div().absolute().top_full().right_0().mt(px(4.)).child(
            deferred(
                anchored()
                    .anchor(Corner::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(2),
        )
    }
}
