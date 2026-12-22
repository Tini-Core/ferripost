//! "Propose a new time" as a guest: a day and a time, the user's day around
//! it, a message, and the answer the organizer gets for the time as it
//! stands. Sent at once; the event stays where it is until the organizer
//! moves it.

use chrono::{Local, NaiveDate, NaiveTime, TimeZone as _};
use ferripost_core::Language;
use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::{Answer, DayStripData, EventTime, TimeProposal};
use gpui::prelude::*;
use gpui::{Context, Div, FocusHandle, div, px, rgb};

use super::parts::{ButtonTone, actions, button, labelled, link, look, tell};
use super::strips::{StripEvent, day_strip};
use super::text::{first_name, organizer_name};
use super::{InvitationCard, InvitationEvent};
use crate::calendar_ui::format::hhmm;
use crate::calendar_ui::time_fields::{day_input, parse_day_input, parse_time_input};
use crate::calendar_ui::types::{InvitationView, RsvpPartstat};
use crate::select::Select;
use crate::text_edit::TextField;

const HOUR_MS: i64 = 3_600_000;
const MESSAGE_HEIGHT: f32 = 48.;

const ANSWERS: [(RsvpPartstat, StringKey); 3] = [
    (RsvpPartstat::Accepted, StringKey::IcAccept),
    (RsvpPartstat::Tentative, StringKey::IcMaybe),
    (RsvpPartstat::Declined, StringKey::IcDecline),
];

/// The field a text belongs to.
#[derive(Clone, Copy)]
enum Field {
    Day,
    From,
    To,
}

pub struct ProposeForm {
    /// The event as it stands.
    now: (i64, i64),
    /// What stands in the fields for day, start and end.
    typed: [String; 3],
    focus: [FocusHandle; 3],
    pub message: String,
    answer: RsvpPartstat,
    answers_open: bool,
    day: Option<(i64, DayStripData)>,
}

impl ProposeForm {
    /// `None` for an invitation without a time.
    pub fn new(
        inv: &InvitationView,
        lang: Language,
        cx: &mut Context<InvitationCard>,
    ) -> Option<Self> {
        let start = inv.start_utc?;
        let end = inv.end_utc.unwrap_or(start + HOUR_MS);
        let day = chrono::DateTime::from_timestamp_millis(start)?
            .with_timezone(&Local)
            .date_naive();
        let given = inv
            .responded_partstat
            .as_deref()
            .and_then(RsvpPartstat::parse);
        Some(Self {
            now: (start, end),
            typed: [day_input(lang, day), hhmm(start), hhmm(end)],
            focus: std::array::from_fn(|_| cx.focus_handle()),
            message: String::new(),
            answer: given.unwrap_or(RsvpPartstat::Tentative),
            answers_open: false,
            day: None,
        })
    }

    pub fn set_day(&mut self, start_utc: i64, day: DayStripData) {
        self.day = Some((start_utc, day));
    }

    #[cfg(test)]
    pub fn type_time(&mut self, from: &str, to: &str) {
        self.typed[1..].clone_from_slice(&[from.to_owned(), to.to_owned()]);
    }

    /// The time in the fields once all three are complete.
    fn range(&self) -> Option<(i64, i64)> {
        let [day, from, to] = &self.typed;
        let day = parse_day_input(day)?;
        let at = |time: &str| wall_ms(day, &parse_time_input(time)?);
        let (start, mut end) = (at(from)?, at(to)?);
        // An end before the start runs past midnight.
        if end <= start {
            end += 24 * HOUR_MS;
        }
        Some((start, end))
    }
}

fn wall_ms(day: NaiveDate, time: &str) -> Option<i64> {
    let time = NaiveTime::parse_from_str(time, "%H:%M").ok()?;
    let at = Local.from_local_datetime(&day.and_time(time));
    // A time that the clock change skips means the hour after it.
    at.earliest()
        .or_else(|| {
            Local
                .from_local_datetime(&(day.and_time(time) + chrono::TimeDelta::hours(1)))
                .earliest()
        })
        .map(|at| at.timestamp_millis())
}

impl InvitationCard {
    /// Asks for the user's hours around the time in the form.
    pub(super) fn ask_proposed_day(&mut self, cx: &mut Context<Self>) {
        if let Some((start_utc, end_utc)) = self.form.as_ref().and_then(ProposeForm::range) {
            cx.emit(InvitationEvent::ProposedTime {
                invitation: self.inv.id,
                start_utc,
                end_utc,
            });
        }
    }

    fn time_input(&self, form: &ProposeForm, field: Field, cx: &Context<Self>) -> TextField {
        TextField::bound(
            &form.focus[field as usize],
            &form.typed[field as usize],
            self.env.palette(),
            cx,
            move |card, text, cx| {
                if let Some(form) = &mut card.form {
                    form.typed[field as usize] = text.to_owned();
                }
                card.ask_proposed_day(cx);
            },
        )
        .boxed()
    }

    fn send_proposal(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let Some((start_utc, end_utc)) = form.range() else {
            return;
        };
        let answer = Answer {
            comment: Some(form.message.trim().to_owned()).filter(|text| !text.is_empty()),
            silent: false,
            occurrence: None,
            ..self.chosen_answer(form.answer)
        };
        cx.emit(InvitationEvent::Propose {
            invitation: self.inv.id,
            proposal: TimeProposal {
                start_utc,
                end_utc,
                answer,
            },
            organizer: organizer_name(&self.env, &self.inv),
        });
        self.busy = true;
    }

    pub(super) fn propose_form(&self, cx: &Context<Self>) -> Div {
        let env = &self.env;
        let Some(form) = &self.form else {
            return div();
        };
        let organizer = organizer_name(env, &self.inv);
        let name = [("name", first_name(&organizer))];
        let when = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .px(px(16.))
            .pb(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(150.))
                    .child(self.time_input(form, Field::Day, cx)),
            )
            .child(
                div()
                    .w(px(64.))
                    .child(self.time_input(form, Field::From, cx)),
            )
            .child("–")
            .child(div().w(px(64.)).child(self.time_input(form, Field::To, cx)));
        let range = form.range();
        let strip = form
            .day
            .as_ref()
            .zip(range)
            .and_then(|((start, day), range)| {
                let event = StripEvent {
                    start_utc: range.0,
                    end_utc: range.1,
                    title: None,
                    was: Some(EventTime {
                        start_utc: form.now.0,
                        end_utc: form.now.1,
                        all_day: false,
                    }),
                    proposed: true,
                };
                // The hours of the time typed before are no answer.
                (*start == range.0).then(|| day_strip(env, day, &event))
            });
        let (toggled, picked) = (cx.weak_entity(), cx.weak_entity());
        let answer = Select::new(
            "inv-propose-answer",
            look(env),
            ANSWERS.map(|(_, key)| env.t(key).into()).to_vec(),
        )
        .chosen(
            ANSWERS
                .iter()
                .position(|(answer, _)| *answer == form.answer),
        )
        .open(form.answers_open)
        .on_toggle(move |open, _, cx| {
            let _ = toggled.update(cx, |card, cx| card.open_answers(open, cx));
        })
        .on_pick(move |i, _, cx| {
            let _ = picked.update(cx, |card, cx| {
                if let Some(form) = &mut card.form {
                    form.answer = ANSWERS[i].0;
                }
                card.open_answers(false, cx);
            });
        });
        let can_send = !self.busy && range.is_some_and(|range| range != form.now);
        let send = button(
            env,
            "inv-propose-send",
            env.t(StringKey::OtSendProposal),
            ButtonTone::Primary,
            can_send,
        )
        .when(can_send, |el| {
            el.on_click(self.change(Self::send_proposal, cx))
        });
        let back = link(env, "inv-propose-back", env.t(StringKey::OtBack), true)
            .on_click(self.change(|card, _| card.form = None, cx));
        div()
            .debug_selector(|| "propose-form".into())
            .flex()
            .flex_col()
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(env.palette().border))
            .child(when)
            .children(strip)
            .child(labelled(
                env,
                env.fmt(StringKey::OtMessageTo, &name),
                self.message_field(&form.message, MESSAGE_HEIGHT, cx),
            ))
            .child(labelled(
                env,
                env.fmt(StringKey::OtUntilDecides, &name),
                div().w(px(220.)).child(answer),
            ))
            .child(actions(env).child(send).child(back))
            .child(tell(env).child(env.fmt(StringKey::OtProposeNote, &name)))
    }

    fn open_answers(&mut self, open: bool, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.answers_open = open;
        }
        cx.emit(InvitationEvent::MenuOpen(open));
        cx.notify();
    }
}
