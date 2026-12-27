//! A guest's proposal for another time, on an event the user organizes
//! (COUNTER), and the organizer's answer to one of the user's (DECLINECOUNTER).
//!
//! Nothing changes until the user chooses: accepting moves the event and
//! sends the update to every guest, keeping tells the guest alone. Either is
//! held for ten seconds with Undo, like an answer. A proposal that is not from
//! that guest, or for an older version, has no buttons.

use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::Answer;
use gpui::prelude::*;
use gpui::{Context, Div, Window, div, px};

use super::details::rows;
use super::parts::{
    ButtonTone, actions, button, frame, heading, labelled, link, marked, note, quote, rich,
    state_line, strong, struck, tell, top,
};
use super::strips::{StripEvent, day_strip};
use super::text::{SECONDS, date_and_time, first_name, held_toast, organizer_name, title};
use super::{InvitationCard, InvitationEvent};
use crate::calendar_ui::format::{format_invitation_when, proposed_when};
use crate::calendar_ui::types::{CounterProposal, CounterStatus, RsvpPartstat};
use crate::icons::IconKind;

const MESSAGE_HEIGHT: f32 = 68.;

fn proposer(counter: &CounterProposal) -> &str {
    counter
        .proposer_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&counter.proposer_email)
}

impl InvitationCard {
    fn decide(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(counter) = self.inv.counter.as_ref().filter(|_| !self.busy) else {
            return;
        };
        let env = &self.env;
        let (partstat, countdown) = if accept {
            let title = title(env, &self.inv);
            (
                RsvpPartstat::Accepted,
                env.fmt(
                    StringKey::OtToastAccept,
                    &[("title", &title), ("s", SECONDS)],
                ),
            )
        } else {
            (
                RsvpPartstat::Declined,
                env.fmt(
                    StringKey::OtToastKeep,
                    &[("name", proposer(counter)), ("s", SECONDS)],
                ),
            )
        };
        let comment = self.options.comment.trim().to_owned();
        let answer = Answer {
            comment: Some(comment).filter(|text| !accept && !text.is_empty()),
            ..Answer::new(partstat)
        };
        self.busy = true;
        self.keeping = false;
        cx.emit(InvitationEvent::Answer {
            invitation: self.inv.id,
            answer,
            countdown,
        });
    }

    pub(super) fn proposal_card(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let (env, inv) = (&self.env, &self.inv);
        let Some(counter) = &inv.counter else {
            return div();
        };
        let name = proposer(counter);
        let named = [("name", name)];
        let first = [("name", first_name(name))];
        let open = counter.status == CounterStatus::Open;
        let head = match counter.status {
            CounterStatus::Accepted => env.fmt(StringKey::OtPropAcceptedHead, &named),
            CounterStatus::Kept => env.t(StringKey::OtPropKeptHead).to_owned(),
            _ if self.keeping => env.t(StringKey::OtPropKeepHead).to_owned(),
            CounterStatus::Open => env.fmt(StringKey::OtPropFrom, &named),
            _ => env.fmt(StringKey::OtPropFromPast, &named),
        };
        let proposed = inv
            .start_utc
            .zip(inv.end_utc)
            .map(|(start, end)| proposed_when(start, end, env.lang))
            .unwrap_or_default();
        let current = counter
            .current
            .map(|time| proposed_when(time.start_utc, time.end_utc, env.lang));
        let has_times = matches!(
            counter.status,
            CounterStatus::Open
                | CounterStatus::Unverified
                | CounterStatus::Accepted
                | CounterStatus::Kept
        );
        let times = (has_times && !self.keeping).then(|| {
            let value = match (counter.status, &current) {
                (CounterStatus::Kept, Some(current)) => rich(&[(current, strong(env))]),
                (CounterStatus::Open, Some(current)) => rich(&[
                    (&proposed, marked(env)),
                    ("\n", Default::default()),
                    (current, struck(env)),
                ]),
                _ => rich(&[(&proposed, marked(env))]),
            };
            rows(
                env,
                vec![(StringKey::IcRowWhen, value.into_any_element())],
                window,
            )
        });
        let undecided = open && inv.pending.is_none();
        let comment = counter
            .comment
            .as_deref()
            .filter(|_| open && !self.keeping)
            .map(|text| quote(env, text));
        let strip = inv
            .day
            .as_ref()
            .zip(inv.start_utc)
            .filter(|_| undecided && !self.keeping)
            .map(|(day, start_utc)| {
                let event = StripEvent {
                    start_utc,
                    end_utc: inv.end_utc.unwrap_or(start_utc),
                    title: inv.summary.as_deref(),
                    was: counter.current,
                    proposed: true,
                };
                day_strip(env, day, &event)
            });
        let card = frame(env, "proposal-card")
            .child(top(heading(env, Some(head), title(env, inv), None, false)))
            .children(times)
            .children(comment)
            .children(strip);
        let decided = date_and_time(env, counter.decided_at.unwrap_or_default());
        let card = match counter.status {
            CounterStatus::Untrusted => {
                card.child(note(env, true, env.t(StringKey::OtPropUntrusted), None))
            }
            CounterStatus::Unverified => {
                let text = env.fmt(StringKey::OtPropUnverified, &named);
                card.child(note(env, true, text, self.open_event_link(cx)))
            }
            CounterStatus::Series => {
                let text = env.fmt(StringKey::OtPropSeries, &named);
                card.child(note(env, true, text, None))
            }
            CounterStatus::Outdated => {
                let time = current.as_deref().unwrap_or("–");
                let text = env.fmt(StringKey::OtPropOutdated, &[("time", time)]);
                card.child(note(env, false, text, self.open_event_link(cx)))
            }
            CounterStatus::Accepted => {
                let text = env.fmt(StringKey::OtPropAcceptedNote, &[("date", &decided)]);
                let links = self.open_event_link(cx).into_iter().collect();
                card.child(state_line(env, IconKind::Check, text, links))
            }
            CounterStatus::Kept => {
                let text = env.fmt(
                    StringKey::OtPropKeptNote,
                    &[first[0], ("date", decided.as_str())],
                );
                card.child(state_line(env, IconKind::Check, text, Vec::new()))
            }
            CounterStatus::Open => card,
        };
        let failure = inv.answer_error.as_ref().filter(|_| inv.pending.is_none());
        let card = card.children(failure.map(|reason| {
            let text = env.fmt(StringKey::IcAnswerFailed, &[("reason", reason)]);
            note(env, true, text, None)
        }));
        let guests = counter.guest_count.to_string();
        if let Some(pending) = &inv.pending {
            let seconds = self.seconds();
            let text = if pending.partstat == RsvpPartstat::Accepted {
                env.fmt(
                    StringKey::OtPropHeldAccept,
                    &[("time", &proposed), ("n", &guests), ("s", &seconds)],
                )
            } else {
                env.fmt(StringKey::OtPropHeldKeep, &[first[0], ("s", &seconds)])
            };
            return card.child(state_line(
                env,
                IconKind::Clock,
                text,
                self.undo_actions(cx),
            ));
        }
        if !undecided {
            return card;
        }
        if self.keeping {
            let keep = env.fmt(StringKey::OtPropKeepTell, &first);
            return card
                .child(labelled(
                    env,
                    env.fmt(StringKey::OtPropMessageTo, &first),
                    self.message_field(&self.options.comment, MESSAGE_HEIGHT, cx),
                ))
                .child(
                    actions(env)
                        .child(
                            button(
                                env,
                                "proposal-keep-tell",
                                keep,
                                ButtonTone::Primary,
                                !self.busy,
                            )
                            .on_click(self.change(|card, cx| card.decide(false, cx), cx)),
                        )
                        .child(
                            link(env, "proposal-back", env.t(StringKey::OtBack), true)
                                .on_click(self.change(|card, _| card.keeping = false, cx)),
                        ),
                );
        }
        card.child(
            actions(env)
                .child(
                    button(
                        env,
                        "proposal-accept",
                        env.t(StringKey::OtPropAccept),
                        ButtonTone::Primary,
                        !self.busy,
                    )
                    .on_click(self.change(|card, cx| card.decide(true, cx), cx)),
                )
                .child(
                    button(
                        env,
                        "proposal-keep",
                        env.t(StringKey::OtPropKeep),
                        ButtonTone::Plain,
                        !self.busy,
                    )
                    .on_click(self.change(|card, _| card.keeping = true, cx)),
                )
                .children(self.open_event_link(cx)),
        )
        .child(tell(env).child(env.fmt(StringKey::OtPropDecideNote, &[("n", &guests), first[0]])))
    }

    /// The organizer keeps the time: the buttons answer the invitation.
    pub(super) fn kept_card(&mut self, cx: &mut Context<Self>) -> Div {
        let (env, inv) = (&self.env, &self.inv);
        let Some(kept) = &inv.kept else {
            return div();
        };
        let organizer = organizer_name(env, inv);
        let when = format_invitation_when(
            inv.start_utc,
            inv.end_utc,
            inv.all_day,
            inv.start_day,
            inv.end_day,
            env.lang,
        );
        let head = heading(
            env,
            Some(env.fmt(StringKey::OtKeepsHead, &[("name", &organizer)])),
            title(env, inv),
            Some(when).filter(|when| !when.is_empty()),
            false,
        );
        let card = frame(env, "kept-card")
            .child(top(head))
            .children(kept.comment.as_deref().map(|text| quote(env, text)));
        let Some(invitation) = kept.invitation_id.filter(|_| kept.trusted) else {
            let key = if kept.trusted {
                StringKey::OtKeepsNoInvitation
            } else {
                StringKey::OtKeepsUntrusted
            };
            return card.child(note(env, !kept.trusted, env.t(key), None));
        };
        let given = kept.my_partstat.as_deref().and_then(RsvpPartstat::parse);
        let answers = [
            ("kept-accept", StringKey::IcAccept, RsvpPartstat::Accepted),
            ("kept-maybe", StringKey::IcMaybe, RsvpPartstat::Tentative),
            ("kept-decline", StringKey::IcDecline, RsvpPartstat::Declined),
        ]
        .map(|(name, key, partstat)| {
            let tone = if given == Some(partstat) {
                ButtonTone::Primary
            } else {
                ButtonTone::Plain
            };
            let event = InvitationEvent::Answer {
                invitation,
                answer: Answer::new(partstat),
                countdown: held_toast(env, inv, partstat, false),
            };
            button(env, name, env.t(key), tone, !self.busy)
                .flex_1()
                .flex_basis(px(0.))
                .justify_center()
                .min_w(px(88.))
                .max_w(px(180.))
                .on_click(self.ask(event, cx))
        });
        card.child(actions(env).children(answers))
            .child(tell(env).child(env.t(StringKey::OtKeepsNote)))
    }
}
