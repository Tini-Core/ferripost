//! The cards above a mail that carries an invitation (iMIP): the invitation
//! itself with its answers, a guest's proposal for another time, and the
//! organizer's answer to one.
//!
//! What they show comes from the mail and is untrusted: everything is plain
//! text, only a known meeting service gets a Join button, and nothing reaches
//! the calendar or the organizer without a click. The cards only say what the
//! user wants ([`InvitationEvent`]); the shell does it and brings the new
//! state back.

mod details;
mod parts;
mod proposal;
mod propose_form;
mod request;
mod strips;
mod suggestion;
mod text;

use std::time::Duration;

use chrono::Local;
use ferripost_dav::itip::{Answer, DayStripData, TimeProposal};
use gpui::prelude::*;
use gpui::{ClickEvent, Context, FocusHandle, Task, Window, div};

use crate::calendar_ui::types::{InvitationMethod, InvitationView, RsvpPartstat};
use crate::reader::ReaderEnv;
use crate::text_edit::TextField;
use propose_form::ProposeForm;
pub use suggestion::{SuggestionAction, suggestion_card};
use text::AnswerOptions;
pub use text::seconds_left;

/// The longest message that goes along with an answer.
const MAX_MESSAGE: usize = 2000;

/// What the user wants to happen.
#[derive(Clone, Debug)]
pub enum InvitationEvent {
    /// Hold this answer for the undo window. The text of the countdown has
    /// "{n}" for the seconds.
    Answer {
        invitation: i64,
        answer: Answer,
        countdown: String,
    },
    Undo(i64),
    SendNow(i64),
    /// Send the reply again that did not get through.
    Retry(i64, RsvpPartstat),
    RemoveCancelled {
        invitation: i64,
        /// The user was told that the sender could not be verified.
        accept_unverified: bool,
    },
    /// Note an answer whose sender could not be verified.
    ApplyReply(i64),
    Propose {
        invitation: i64,
        proposal: TimeProposal,
        organizer: String,
    },
    /// The proposed time changed: the card needs the user's hours around it.
    ProposedTime {
        invitation: i64,
        start_utc: i64,
        end_utc: i64,
    },
    OpenEvent {
        object_id: i64,
        recurrence_id: Option<String>,
    },
    OpenThread(String),
    ShowDeclined,
    Join(String),
}

/// One card. It lives as long as its mail is open.
pub struct InvitationCard {
    env: ReaderEnv,
    inv: InvitationView,
    options: AnswerOptions,
    /// The answer buttons are back although an answer was given.
    changing: bool,
    menu_open: bool,
    all_guests: bool,
    all_notes: bool,
    form: Option<ProposeForm>,
    /// The organizer writes why the time stays.
    keeping: bool,
    /// Waits for the shell to carry something out.
    busy: bool,
    message_focus: FocusHandle,
    ticker: Option<Task<()>>,
}

impl gpui::EventEmitter<InvitationEvent> for InvitationCard {}

impl InvitationCard {
    pub fn new(env: ReaderEnv, inv: InvitationView, cx: &mut Context<Self>) -> Self {
        let mut card = Self {
            env,
            inv,
            options: AnswerOptions::default(),
            changing: false,
            menu_open: false,
            all_guests: false,
            all_notes: false,
            form: None,
            keeping: false,
            busy: false,
            message_focus: cx.focus_handle(),
            ticker: None,
        };
        card.tick(cx);
        card
    }

    pub fn invitation_id(&self) -> i64 {
        self.inv.id
    }

    /// The state after something happened; what the user has open stays.
    pub fn set_invitation(&mut self, inv: InvitationView, cx: &mut Context<Self>) {
        self.inv = inv;
        self.busy = false;
        self.tick(cx);
        cx.notify();
    }

    /// The user's hours around the time in the proposal form.
    pub fn set_proposal_day(&mut self, start_utc: i64, day: DayStripData, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.set_day(start_utc, day);
            cx.notify();
        }
    }

    /// The proposal went out.
    pub fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    /// Counts the seconds while an answer is held.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.inv.pending else {
            self.ticker = None;
            return;
        };
        let until = pending.sends_at;
        self.ticker = Some(cx.spawn(async move |card, cx| {
            while Local::now().timestamp_millis() < until {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if card.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        }));
    }

    fn seconds(&self) -> String {
        let until = self.inv.pending.as_ref().map(|pending| pending.sends_at);
        seconds_left(until, Local::now().timestamp_millis()).to_string()
    }

    /// A click that asks the shell for something and waits for its answer.
    fn ask(
        &self,
        event: InvitationEvent,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |card, _, _, cx| {
            if card.busy {
                return;
            }
            card.busy = true;
            cx.emit(event.clone());
            cx.notify();
        })
    }

    /// A click that only leads somewhere.
    fn go(
        &self,
        event: InvitationEvent,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |_, _, _, cx| cx.emit(event.clone()))
    }

    /// A click that changes only the card.
    fn change(
        &self,
        change: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |card, _, _, cx| {
            change(card, cx);
            cx.notify();
        })
    }

    fn open_event(&self) -> Option<InvitationEvent> {
        let event = self.inv.local_event.as_ref()?;
        Some(InvitationEvent::OpenEvent {
            object_id: event.object_id,
            recurrence_id: event.recurrence_id.clone(),
        })
    }

    /// The field for a message to the other side.
    fn message_field(&self, value: &str, height: f32, cx: &Context<Self>) -> TextField {
        TextField::bound(
            &self.message_focus,
            value,
            self.env.palette(),
            cx,
            |card, text, _| card.set_message(text),
        )
        .multiline()
        .min_height(height)
        .max_chars(MAX_MESSAGE)
        .boxed()
    }

    fn set_message(&mut self, text: &str) {
        match &mut self.form {
            Some(form) => form.message = text.to_owned(),
            None => self.options.comment = text.to_owned(),
        }
    }
}

impl Render for InvitationCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = match self.inv.method {
            InvitationMethod::Counter => self.proposal_card(window, cx),
            InvitationMethod::DeclineCounter => self.kept_card(cx),
            _ => self.request_card(window, cx),
        };
        div().mb_2p5().child(card)
    }
}

#[cfg(test)]
mod tests;
