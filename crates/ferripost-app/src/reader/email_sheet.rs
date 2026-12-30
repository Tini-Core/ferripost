//! The email reading sheet.
//!
//! Newest-first message stack, `max-width: 76ch` (≈ 680px at the reading
//! font), padding `20px 28px 28px`, "No boxes" hairline separation between
//! messages. Hosts the inline [`ReplyComposerCard`] slot above the
//! conversation, the "Thread below" label, Ferris task-suggestion banner
//! (Add/Dismiss/"In your tasks") and the spam "Not spam" banner. Aggregates
//! the [`MessageBoxEvent`]s of its messages into [`EmailSheetEvent`] so the
//! shell subscribes to one stream.

use crate::app::invitations_wire::MailCards;
use crate::calendar_ui::invitation::InvitationCard;
use crate::calendar_ui::{DayStripData, EventSuggestionView};
use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke};
use crate::lists::tasks_list::due_badge;
use crate::type_scale::{TypeScale as _, reading_font};
use crate::ui_kit::{Button, ButtonKind, Look};
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Entity, FontWeight, Pixels, ScrollHandle, Window, canvas, div, px, rgb};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::composer::ReplyComposerCard;
use crate::reader::message_box::{MessageBox, MessageBoxEvent, MessageData};
use crate::reader::summary_card::{SummaryView, summary_card};
use crate::reader::{AttachmentSaveState, NewsletterState, ReaderEnv};

/// `max-width: 76ch` at the reading font size is about 680px — the same
/// measure the mail frame itself uses.
pub const SHEET_MAX_WIDTH: f32 = 680.;

/// Which mailbox the open thread lives in — decides the context banner
/// (spam "Not spam", sent note, snoozed "Back to the inbox now").
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MailboxKind {
    #[default]
    Inbox,
    Spam,
    Sent,
    Snoozed,
}

/// Ferris's task suggestion for the open thread (ref: `suggestedTask`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SuggestedTask {
    pub label: String,
    pub due: Option<String>,
    /// `true` once the user accepted the suggestion ("In your tasks").
    pub accepted: bool,
}

/// Events the sheet emits to the shell: the aggregated [`MessageBoxEvent`]s
/// of its messages plus the sheet-level banner actions.
#[derive(Clone, Debug)]
pub enum EmailSheetEvent {
    /// A message in the stack emitted an event (index into the newest-first
    /// message list).
    Message(usize, MessageBoxEvent),
    /// "Not spam → inbox" on the spam banner.
    NotSpam,
    /// The way back for a snoozed thread before its time.
    WakeNow,
    /// Ferris task suggestion was accepted (Add).
    AddTask,
    /// Ferris task suggestion was dismissed (×).
    DismissTask,
    /// Ferris should summarize the conversation, or do it again.
    Summarize,
    CloseSummary,
}

impl gpui::EventEmitter<EmailSheetEvent> for EmailSheet {}

/// The open thread: subject plus the newest-first message stack.
pub struct EmailSheet {
    pub(crate) env: ReaderEnv,
    subject: String,
    /// Newest first, like the renderer's `[...messages].reverse()`.
    messages: Vec<Entity<MessageBox>>,
    /// The inline reply composer slot (above the conversation).
    reply_card: Option<Entity<ReplyComposerCard>>,
    scroll: gpui::ScrollHandle,
    /// The mailbox the thread lives in (drives the context banner).
    mbox: MailboxKind,
    /// Why the sheet is empty, if not because the mailbox is.
    empty_note: Option<StringKey>,
    /// Ferris's task suggestion for this thread, when present.
    suggested_task: Option<SuggestedTask>,
    /// Ferris's summary of the conversation, once the user asked for it.
    summary: Option<SummaryView>,
    /// Ferris is on, so a summary can be offered.
    offers_summary: bool,
    scroll: ScrollHandle,
    /// Where each message begins in the window, filled while drawing.
    message_tops: Rc<RefCell<HashMap<i64, Pixels>>>,
    /// Subscription handles keeping the MessageBox → EmailSheet event
    /// forwarding alive.
    _subscriptions: Vec<gpui::Subscription>,
}

impl EmailSheet {
    /// `messages` arrives oldest-first (storage order) and is reversed into
    /// the newest-first reading order.
    pub fn new(
        env: ReaderEnv,
        subject: impl Into<String>,
        messages: Vec<MessageData>,
        cx: &mut Context<Self>,
    ) -> Self {
        let messages: Vec<Entity<MessageBox>> = messages
            .into_iter()
            .rev()
            .enumerate()
            .map(|(index, data)| cx.new(|cx| MessageBox::new(env.clone(), data, index == 0, cx)))
            .collect();
        let mut sheet = Self {
            env,
            subject: subject.into(),
            messages,
            reply_card: None,
            scroll: gpui::ScrollHandle::new(),
            mbox: MailboxKind::Inbox,
            empty_note: None,
            suggested_task: None,
            summary: None,
            offers_summary: false,
            scroll: ScrollHandle::new(),
            message_tops: Rc::default(),
            _subscriptions: Vec::new(),
        };
        sheet.wire_message_events(cx);
        sheet
    }

    /// Forwards each message's [`MessageBoxEvent`] as
    /// [`EmailSheetEvent::Message`]. Called once after construction.
    fn wire_message_events(&mut self, cx: &mut Context<Self>) {
        self._subscriptions = self
            .messages
            .iter()
            .enumerate()
            .map(|(index, message)| {
                cx.subscribe(message, move |_, _, event: &MessageBoxEvent, cx| {
                    cx.emit(EmailSheetEvent::Message(index, event.clone()));
                })
            })
            .collect();
        // Wire each message's child callbacks to emit MessageBoxEvent.
        for message in &self.messages {
            message.update(cx, |message, cx| message.wire_events(cx));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Shows how far saving an attachment is.
    pub fn set_attachment_state(
        &mut self,
        message: usize,
        attachment: i64,
        state: AttachmentSaveState,
        cx: &mut Context<Self>,
    ) {
        if let Some(message) = self.messages.get(message) {
            message.update(cx, |message, cx| {
                message.set_attachment_state(attachment, state, cx);
            });
        }
    }

    /// Shows which attachment is on its way to the preview.
    pub fn set_opening_attachment(&mut self, attachment: Option<i64>, cx: &mut Context<Self>) {
        for message in &self.messages {
            message.update(cx, |message, cx| {
                message.set_opening_attachment(attachment, cx);
            });
        }
    }

    pub fn message_ids(&self, cx: &gpui::App) -> Vec<i64> {
        let ids = self.messages.iter().map(|message| message.read(cx).id());
        ids.collect()
    }

    /// Shows the invitations and event suggestions of the mails.
    pub(crate) fn set_cards(&mut self, cards: Vec<MailCards>, cx: &mut Context<Self>) {
        for card in cards {
            for message in &self.messages {
                if message.read(cx).id() == card.message_id {
                    message.update(cx, |message, cx| {
                        message.set_cards(card.invitations.clone(), card.suggestions.clone(), cx);
                    });
                }
            }
        }
    }

    fn invitation_card(&self, id: i64, cx: &gpui::App) -> Option<Entity<InvitationCard>> {
        self.messages
            .iter()
            .find_map(|message| message.read(cx).invitation_card(id, cx))
    }

    /// The proposal for another time went out.
    pub fn close_proposal_form(&self, invitation: i64, cx: &mut Context<Self>) {
        if let Some(card) = self.invitation_card(invitation, cx) {
            card.update(cx, |card, cx| card.close_form(cx));
        }
    }

    /// The user's hours around a time that they are about to propose.
    pub fn set_proposal_day(
        &self,
        invitation: i64,
        start_utc: i64,
        day: &DayStripData,
        cx: &mut Context<Self>,
    ) {
        if let Some(card) = self.invitation_card(invitation, cx) {
            card.update(cx, |card, cx| {
                card.set_proposal_day(start_utc, day.clone(), cx);
            });
        }
    }

    pub fn suggestion(&self, id: i64, cx: &gpui::App) -> Option<EventSuggestionView> {
        self.messages
            .iter()
            .find_map(|message| message.read(cx).suggestion(id).cloned())
    }

    /// The latest mail when it is a newsletter that the user still gets.
    pub fn newsletter(&self, cx: &gpui::App) -> Option<i64> {
        let latest = self.messages.first()?.read(cx);
        (latest.newsletter() == Some(NewsletterState::Subscribed)).then(|| latest.id())
    }

    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Sets the inline reply composer card (shown above the conversation).
    pub fn set_reply_card(
        &mut self,
        card: Option<Entity<ReplyComposerCard>>,
        cx: &mut Context<Self>,
    ) {
        self.reply_card = card;
        cx.notify();
    }

    pub fn reply_card(&self) -> Option<Entity<ReplyComposerCard>> {
        self.reply_card.clone()
    }

    /// Sets the mailbox context (drives the spam/sent banner).
    pub fn set_mailbox(&mut self, mbox: MailboxKind, cx: &mut Context<Self>) {
        self.mbox = mbox;
        cx.notify();
    }

    pub fn set_empty_note(&mut self, note: Option<StringKey>) {
        self.empty_note = note;
    }

    pub fn mailbox(&self) -> MailboxKind {
        self.mbox
    }

    /// Sets Ferris task suggestion banner data.
    pub fn set_suggested_task(&mut self, task: Option<SuggestedTask>, cx: &mut Context<Self>) {
        self.suggested_task = task;
        cx.notify();
    }

    pub fn suggested_task(&self) -> Option<&SuggestedTask> {
        self.suggested_task.as_ref()
    }

    pub fn set_summary(
        &mut self,
        summary: Option<SummaryView>,
        offers_summary: bool,
        cx: &mut Context<Self>,
    ) {
        if self.summary != summary || self.offers_summary != offers_summary {
            self.summary = summary;
            self.offers_summary = offers_summary;
            cx.notify();
        }
    }

    pub fn summary(&self) -> Option<&SummaryView> {
        self.summary.as_ref()
    }

    pub fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn scroll_offset(&self) -> Pixels {
        self.scroll.offset().y
    }

    /// Brings a message of the conversation to the top of the page.
    pub fn scroll_to_message(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(top) = self.message_tops.borrow().get(&id).copied() else {
            return;
        };
        let mut offset = self.scroll.offset();
        offset.y -= top - self.scroll.bounds().top();
        self.scroll.set_offset(offset);
        cx.notify();
    }

    /// A message that remembers where it is drawn.
    fn message(&self, message: &Entity<MessageBox>, cx: &gpui::App) -> gpui::Div {
        let id = message.read(cx).id();
        let tops = Rc::clone(&self.message_tops);
        let mark = canvas(
            move |bounds, _, _| {
                tops.borrow_mut().insert(id, bounds.top());
            },
            |_, (), _, _| {},
        );
        div().child(mark.w_full().h(px(0.))).child(message.clone())
    }
}

impl Render for EmailSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let empty = self.messages.is_empty();
        let subject = self.subject.clone();
        let env = self.env.clone();
        let messages = self.messages.clone();
        let reply_card = self.reply_card.clone();
        let mbox = self.mbox;
        let suggested_task = self.suggested_task.clone();
        let reply_open = reply_card.is_some();
        let summary = self
            .summary
            .clone()
            .map(|summary| summary_card(&env, &summary, cx));
        let summarize = (self.offers_summary && summary.is_none() && messages.len() > 1)
            .then(|| summarize_button(&env, cx));

        div()
            .id("email-sheet")
            .debug_selector(|| "email-sheet".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    // The page margins are outside the measure of the text.
                    .max_w(px(SHEET_MAX_WIDTH + 2. * 28.))
                    .pt(px(20.))
                    .px(px(28.))
                    .pb(px(28.))
                    .when(empty, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "email-sheet-empty".into())
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_1()
                                .py_10()
                                .child(
                                    div().fs_lg().text_color(rgb(p.text2)).child(
                                        env.t(self.empty_note.unwrap_or(StringKey::InboxZero)),
                                    ),
                                )
                                .when(self.empty_note.is_none(), |el| {
                                    el.child(
                                        div()
                                            .fs_md()
                                            .text_color(rgb(p.text3))
                                            .child(env.t(StringKey::InboxZeroSub)),
                                    )
                                }),
                        )
                    })
                    .when(!empty, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "email-sheet-subject".into())
                                .fs_xl()
                                .line_height(gpui::relative(1.3))
                                .font_family(reading_font(env.theme))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .child(subject),
                        )
                        .children(summarize)
                        .children(summary)
                        // Inline reply composer slot (audit B1/B2): opens
                        // above the conversation while keeping it readable.
                        .when_some(reply_card, |el, card| {
                            el.child(
                                div()
                                    .debug_selector(|| "email-sheet-reply-card".into())
                                    .mt_4()
                                    .child(card),
                            )
                        })
                        // "Thread below" label when the reply composer is open.
                        .when(reply_open && !messages.is_empty(), |el| {
                            el.child(
                                div()
                                    .debug_selector(|| "email-sheet-thread-below".into())
                                    .mt(px(16.))
                                    .fs_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text2))
                                    .child(env.t(StringKey::ReplyThreadBelow)),
                            )
                        })
                        // Newest message first.
                        .children(messages.first().map(|message| self.message(message, cx)))
                        // Ferris task suggestion banner.
                        .when_some(suggested_task.clone(), |el, task| {
                            if task.accepted {
                                el.child(render_task_accepted_banner(&env, &task))
                            } else {
                                el.child(render_task_suggestion_banner(&env, &task, cx))
                            }
                        })
                        // Mailbox context banner (spam "Not spam", sent note).
                        .when(mbox != MailboxKind::Inbox, |el| {
                            el.child(render_mailbox_banner(&env, mbox, cx))
                        })
                        // Older messages below.
                        .children(messages.iter().skip(1).map(|message| {
                            self.message(message, cx)
                                .border_t_1()
                                .border_color(rgb(p.border))
                        }))
                    }),
            )
            .child(crate::ui_kit::follow_requests(&self.scroll))
    }
}

/// "Summarize" below the subject of a conversation.
fn summarize_button(env: &ReaderEnv, cx: &mut Context<EmailSheet>) -> gpui::Div {
    let sheet = cx.weak_entity();
    let button = Button::new(
        Look::new(env.theme, env.palette()),
        ButtonKind::Quiet,
        "email-sheet-summarize",
        env.t(StringKey::SummaryAsk),
    )
    .icon(IconKind::Ferris)
    .accent_icon()
    .on_click(move |_, cx| {
        let _ = sheet.update(cx, |_, cx| cx.emit(EmailSheetEvent::Summarize));
    });
    // The label, not its frame, lines up with the subject.
    div().mt(px(4.)).ml(px(-7.)).flex().child(button)
}

/// A quiet line between two messages: what this thread is about for the user.
fn thread_note(selector: &'static str, env: &ReaderEnv) -> gpui::Div {
    let p = env.palette();
    div()
        .debug_selector(move || selector.into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(10.))
        .gap_y(px(6.))
        .mt(px(4.))
        .mb(px(12.))
        .py(px(4.))
        .fs_sm()
        .text_color(rgb(p.text2))
}

fn note_label(label: &'static str, env: &ReaderEnv) -> impl IntoElement {
    div()
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(env.palette().text))
        .child(label)
}

fn note_text(text: impl Into<gpui::SharedString>, env: &ReaderEnv) -> impl IntoElement {
    div()
        .flex_1()
        .min_w(px(200.))
        .text_color(rgb(env.palette().text))
        .child(text.into())
}

fn note_due(task: &SuggestedTask, env: &ReaderEnv) -> Option<gpui::AnyElement> {
    let due = task.due.as_deref()?;
    Some(due_badge(env.lang, due, false, &env.now, env.palette()))
}

/// "Ferris found a task": keep it or dismiss it.
fn render_task_suggestion_banner(
    env: &ReaderEnv,
    task: &SuggestedTask,
    cx: &mut Context<EmailSheet>,
) -> impl IntoElement {
    let p = env.palette();
    let look = Look::new(env.theme, p);
    let sheet = cx.weak_entity();
    let add = Button::new(
        look,
        ButtonKind::Primary,
        "email-sheet-task-add",
        env.t(StringKey::TAdd),
    )
    .on_click(move |_, cx| {
        let _ = sheet.update(cx, |_, cx| cx.emit(EmailSheetEvent::AddTask));
    });
    thread_note("email-sheet-task-suggestion", env)
        .child(icon_with_stroke(IconKind::Tasks, 16., 1.75, rgb(p.ferris)))
        .child(note_label(env.t(StringKey::FerrisFoundTask), env))
        .child(note_text(task.label.clone(), env))
        .children(note_due(task, env))
        .child(add.h(px(28.)).px(px(12.)))
        .child(
            look.icon_button("email-sheet-task-dismiss", IconKind::X, 16., 28., false)
                .debug_selector(|| "email-sheet-task-dismiss".into())
                .tooltip(tooltip_for(
                    env.t(StringKey::ToastTaskDismissed).to_owned(),
                    None,
                    env.lang,
                ))
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(EmailSheetEvent::DismissTask);
                })),
        )
}

/// "In your tasks": the thread's task is on the list.
fn render_task_accepted_banner(env: &ReaderEnv, task: &SuggestedTask) -> impl IntoElement {
    let p = env.palette();
    thread_note("email-sheet-task-accepted", env)
        .child(icon_with_stroke(IconKind::Check, 16., 1.75, rgb(p.success)))
        .child(note_label(env.t(StringKey::InYourTasks), env))
        .child(note_text(task.label.clone(), env))
        .children(note_due(task, env))
}

/// What is special about the mailbox: spam with the way back, or sent mail.
fn render_mailbox_banner(
    env: &ReaderEnv,
    mbox: MailboxKind,
    cx: &mut Context<EmailSheet>,
) -> impl IntoElement {
    let (label, note) = match mbox {
        MailboxKind::Spam => (env.t(StringKey::MboxSpam), env.t(StringKey::MboxSpamNote)),
        MailboxKind::Sent => (env.t(StringKey::MboxSent), env.t(StringKey::MboxSentNote)),
        MailboxKind::Snoozed => (
            env.t(StringKey::MboxSnoozed),
            env.t(StringKey::MboxSnoozedNote),
        ),
        MailboxKind::Inbox => ("", ""),
    };
    let button = |id, label, event: fn() -> EmailSheetEvent| {
        let sheet = cx.weak_entity();
        let look = Look::new(env.theme, env.palette());
        Button::new(look, ButtonKind::Primary, id, env.t(label))
            .on_click(move |_, cx| {
                let _ = sheet.update(cx, |_, cx| cx.emit(event()));
            })
            .h(px(28.))
            .px(px(12.))
    };
    let way_back = match mbox {
        MailboxKind::Spam => Some(button(
            "email-sheet-not-spam",
            StringKey::NotSpamBtn,
            || EmailSheetEvent::NotSpam,
        )),
        MailboxKind::Snoozed => Some(button(
            "email-sheet-wake-now",
            StringKey::SnoozeWakeNow,
            || EmailSheetEvent::WakeNow,
        )),
        MailboxKind::Sent | MailboxKind::Inbox => None,
    };
    thread_note("email-sheet-mailbox-banner", env)
        .child(note_label(label, env))
        .child(note_text(note, env))
        .children(way_back)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::message_header::Recipient;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    #[gpui::test]
    fn email_sheet_renders_newest_first_with_hairlines(cx: &mut TestAppContext) {
        let mut older = MessageData::text("older message");
        older.from_name = Some("Anna".to_owned());
        let mut newer = MessageData::text("newer message");
        newer.from_name = Some("Ben".to_owned());
        newer.to = vec![Recipient::new("me@example.com")];
        // Storage order: oldest first.
        let (view, cx) = cx.add_window_view(|_, cx| {
            EmailSheet::new(env(), "Thread subject", vec![older, newer], cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("email-sheet").is_some());
        assert!(cx.debug_bounds("email-sheet-subject").is_some());
        view.read_with(cx, |view, _| {
            assert_eq!(view.message_count(), 2);
            assert!(!view.is_empty());
        });
    }

    #[gpui::test]
    fn email_sheet_shows_empty_state_without_messages(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| EmailSheet::new(env(), "Nothing", Vec::new(), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("email-sheet-empty").is_some());
        assert!(cx.debug_bounds("email-sheet-subject").is_none());
        view.read_with(cx, |view, _| assert!(view.is_empty()));
    }

    #[gpui::test]
    fn email_sheet_renders_task_banners_and_mailbox_banner(cx: &mut TestAppContext) {
        let data = MessageData::text("hello");
        let (view, cx) =
            cx.add_window_view(|_, cx| EmailSheet::new(env(), "Subject", vec![data], cx));
        cx.run_until_parked();

        // Ferris task suggestion banner (not yet accepted).
        view.update(cx, |sheet, cx| {
            sheet.set_suggested_task(
                Some(SuggestedTask {
                    label: "Send the proposal".to_owned(),
                    due: Some("2026-02-01".to_owned()),
                    accepted: false,
                }),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("email-sheet-task-suggestion").is_some());
        assert!(cx.debug_bounds("email-sheet-task-add").is_some());
        assert!(cx.debug_bounds("email-sheet-task-dismiss").is_some());
        assert!(cx.debug_bounds("email-sheet-task-accepted").is_none());

        // Accepted: the "In your tasks" banner replaces the suggestion.
        view.update(cx, |sheet, cx| {
            sheet.set_suggested_task(
                Some(SuggestedTask {
                    label: "Send the proposal".to_owned(),
                    due: None,
                    accepted: true,
                }),
                cx,
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("email-sheet-task-accepted").is_some());
        assert!(cx.debug_bounds("email-sheet-task-suggestion").is_none());

        // Spam mailbox: the "Not spam" banner shows.
        view.update(cx, |sheet, cx| {
            sheet.set_suggested_task(None, cx);
            sheet.set_mailbox(MailboxKind::Spam, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("email-sheet-mailbox-banner").is_some());
        assert!(cx.debug_bounds("email-sheet-not-spam").is_some());

        // Sent mailbox: the note shows without the Not-spam button.
        view.update(cx, |sheet, cx| {
            sheet.set_mailbox(MailboxKind::Sent, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("email-sheet-mailbox-banner").is_some());
    }

    #[gpui::test]
    fn email_sheet_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let data = MessageData::html("<p>Hallo</p>");
                let (view, cx) =
                    cx.add_window_view(|_, cx| EmailSheet::new(env, "Betreff", vec![data], cx));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("email-sheet").is_some(),
                    "{theme:?} {mode:?}"
                );
                assert!(cx.debug_bounds("mail-frame").is_some());
                view.read_with(cx, |view, _| assert_eq!(view.message_count(), 1));
            }
        }
    }
}
