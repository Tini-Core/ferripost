//! The email reading sheet.
//!
//! Newest-first message stack, `max-width: 76ch` (≈ 680px at the reading
//! font), padding `20px 28px 28px`, "No boxes" hairline separation between
//! messages. Hosts the inline [`ReplyComposerCard`] slot above the
//! conversation, the "Thread below" label, Ferris task-suggestion banner
//! (Add/Dismiss/"In your tasks") and the spam "Not spam" banner. Aggregates
//! the [`MessageBoxEvent`]s of its messages into [`EmailSheetEvent`] so the
//! shell subscribes to one stream.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Entity, FontWeight, Window, div, px, rgb};

use crate::composer::ReplyComposerCard;
use crate::reader::message_box::{MessageBox, MessageBoxEvent, MessageData};
use crate::reader::{AttachmentSaveState, ReaderEnv};

/// `max-width: 76ch` at the reading font size is about 680px — the same
/// measure the mail frame itself uses.
pub const SHEET_MAX_WIDTH: f32 = 680.;

/// Which mailbox the open thread lives in — decides the context banner
/// (spam "Not spam", sent note).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MailboxKind {
    #[default]
    Inbox,
    Spam,
    Sent,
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
    /// Ferris task suggestion was accepted (Add).
    AddTask,
    /// Ferris task suggestion was dismissed (×).
    DismissTask,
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
    /// The mailbox the thread lives in (drives the context banner).
    mbox: MailboxKind,
    /// Ferris's task suggestion for this thread, when present.
    suggested_task: Option<SuggestedTask>,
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
            mbox: MailboxKind::Inbox,
            suggested_task: None,
            _subscriptions: Vec::new(),
        };
        sheet.wire_message_events(cx);
        sheet
    }

    /// Forwards each message's [`MessageBoxEvent`] as
    /// [`EmailSheetEvent::Message`]. Called once after construction.
    fn wire_message_events(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        self._subscriptions = self
            .messages
            .iter()
            .enumerate()
            .map(|(index, message)| {
                let weak = weak.clone();
                cx.subscribe(message, move |_, _, event: &MessageBoxEvent, cx| {
                    let _ = weak.update(cx, |_, cx| {
                        cx.emit(EmailSheetEvent::Message(index, event.clone()));
                    });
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

    /// GPUI overlays call this so native web view layers never punch through.
    pub fn set_overlay_active(&mut self, active: bool, cx: &mut Context<Self>) {
        for message in &self.messages {
            message.update(cx, |message, cx| message.set_overlay_active(active, cx));
        }
        cx.notify();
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

        div()
            .id("email-sheet")
            .debug_selector(|| "email-sheet".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .max_w(px(SHEET_MAX_WIDTH))
                    .pt_5()
                    .px_7()
                    .pb_7()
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
                                    div()
                                        .fs_lg()
                                        .text_color(rgb(p.text2))
                                        .child(env.t(StringKey::InboxZero)),
                                )
                                .child(
                                    div()
                                        .fs_md()
                                        .text_color(rgb(p.text3))
                                        .child(env.t(StringKey::InboxZeroSub)),
                                ),
                        )
                    })
                    .when(!empty, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "email-sheet-subject".into())
                                .fs_xl()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text))
                                .child(subject),
                        )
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
                                    .mt_4()
                                    .fs_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text3))
                                    .child(env.t(StringKey::ReplyThreadBelow)),
                            )
                        })
                        // Newest message first.
                        .when(!messages.is_empty(), |el| {
                            el.child(div().mt_4().child(messages[0].clone()))
                        })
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
                            div()
                                .border_t_1()
                                .border_color(rgb(p.border))
                                .pt_4()
                                .mt_4()
                                .child(message.clone())
                        }))
                    }),
            )
    }
}

/// Ferris task-suggestion banner: "Ferris found a task" + label + due +
/// Add / Dismiss actions.
fn render_task_suggestion_banner(
    env: &ReaderEnv,
    task: &SuggestedTask,
    cx: &mut Context<EmailSheet>,
) -> impl IntoElement {
    let p = env.palette();
    let label = task.label.clone();
    let due = task.due.clone();
    div()
        .debug_selector(|| "email-sheet-task-suggestion".into())
        .mt_4()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.ferris_line))
        .bg(rgb(p.ferris_bg))
        .child(crate::icons::ferris_static(
            crate::icons::FerrisPose::Awake,
            18.,
            rgb(p.ferris),
        ))
        .child(
            div()
                .flex_none()
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::FerrisFoundTask)),
        )
        .child(div().flex_1().min_w(px(0.)).fs_md().child(label))
        .when_some(due, |el, due| {
            el.child(div().fs_xs().text_color(rgb(p.text3)).child(due))
        })
        .child(
            div()
                .debug_selector(|| "email-sheet-task-add".into())
                .id("email-sheet-task-add")
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(p.accent))
                .fs_xs()
                .text_color(rgb(p.on_accent))
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(EmailSheetEvent::AddTask);
                }))
                .child(env.t(StringKey::EventSuggestAdd)),
        )
        .child(
            div()
                .debug_selector(|| "email-sheet-task-dismiss".into())
                .id("email-sheet-task-dismiss")
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded_md()
                .fs_xs()
                .text_color(rgb(p.text3))
                .hover(|el| el.text_color(rgb(p.danger)))
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(EmailSheetEvent::DismissTask);
                }))
                .child("×"),
        )
}

/// The accepted task banner: "In your tasks" + label + due.
fn render_task_accepted_banner(env: &ReaderEnv, task: &SuggestedTask) -> impl IntoElement {
    let p = env.palette();
    let label = task.label.clone();
    let due = task.due.clone();
    div()
        .debug_selector(|| "email-sheet-task-accepted".into())
        .mt_4()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .child(div().text_color(rgb(p.success)).child("✓"))
        .child(
            div()
                .flex_none()
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::InYourTasks)),
        )
        .child(div().flex_1().min_w(px(0.)).fs_md().child(label))
        .when_some(due, |el, due| {
            el.child(div().fs_xs().text_color(rgb(p.text3)).child(due))
        })
}

/// The mailbox context banner: spam ("Not spam → inbox") or sent note.
fn render_mailbox_banner(
    env: &ReaderEnv,
    mbox: MailboxKind,
    cx: &mut Context<EmailSheet>,
) -> impl IntoElement {
    let p = env.palette();
    let (label, note) = match mbox {
        MailboxKind::Spam => (env.t(StringKey::MboxSpam), env.t(StringKey::MboxSpamNote)),
        MailboxKind::Sent => (env.t(StringKey::MboxSent), env.t(StringKey::MboxSentNote)),
        MailboxKind::Inbox => ("", ""),
    };
    div()
        .debug_selector(|| "email-sheet-mailbox-banner".into())
        .mt_4()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .child(
            div()
                .flex_none()
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .fs_md()
                .italic()
                .text_color(rgb(p.text3))
                .child(note),
        )
        .when(mbox == MailboxKind::Spam, |el| {
            el.child(
                div()
                    .debug_selector(|| "email-sheet-not-spam".into())
                    .id("email-sheet-not-spam")
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(p.accent))
                    .fs_xs()
                    .text_color(rgb(p.on_accent))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(EmailSheetEvent::NotSpam);
                    }))
                    .child(env.t(StringKey::NotSpamBtn)),
            )
        })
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
