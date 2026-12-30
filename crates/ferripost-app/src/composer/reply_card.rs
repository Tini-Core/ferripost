//! The inline reply/reply-all/forward card.
//!
//! Embedded at the bottom of the message sheet: recipient row computed by
//! [`compute_reply_recipients`], ⌘⇧A toggling Reply vs Reply-All and an
//! editable subject toggle. The text, its tools and the way to a finished
//! mail are shared with the new-mail sheet and live in [`super::mail_core`].
//! Forward mode prefills subject and quoted body via
//! [`forward_subject`]/[`forward_body`].

use crate::chrome::sidebar::tooltip_for;
use crate::one_line::one_line;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use std::cell::RefCell;
use std::rc::Rc;

use ferripost_core::i18n::{StringKey, fmt};
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::ferris_bar::{FerrisVariant, reply_note_slot};
use super::from_picker::{AccountSummary, FromAccountPicker};
use super::mail_core::{self, Actions, Composer, ComposerEvent, Envelope, MailCore};
use super::recipient_input::RecipientInput;
use super::reply_logic::{ReplyMessage, ReplyRecipients, ReplyScope, compute_reply_recipients};
use super::send_state::RestoredDraft;

/// The card's mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyMode {
    Reply,
    ReplyAll,
    Forward,
}

impl ReplyMode {
    /// Without anyone else, "Reply all" is a normal reply.
    fn for_others(self, others: usize) -> Self {
        match self {
            Self::ReplyAll if others == 0 => Self::Reply,
            mode => mode,
        }
    }

    fn scope(self) -> ReplyScope {
        match self {
            Self::Reply | Self::Forward => ReplyScope::Sender,
            Self::ReplyAll => ReplyScope::All,
        }
    }
}

/// How many people "Reply all" adds to the sender.
fn count_others(messages: &[ReplyMessage], own_emails: &[String]) -> usize {
    let count = |scope| {
        compute_reply_recipients(messages, own_emails, scope).map_or(0, |r| r.to.len() + r.cc.len())
    };
    count(ReplyScope::All).saturating_sub(count(ReplyScope::Sender))
}

impl gpui::EventEmitter<ComposerEvent> for ReplyComposerCard {}

actions!(
    ferripost,
    [
        ToggleReplyScope,
        ReplySend,
        ReplySendLater,
        ReplyDiscard,
        ToggleSubjectEdit
    ]
);

/// The inline reply composer card.
pub struct ReplyComposerCard {
    core: MailCore,
    focus: FocusHandle,
    mode: ReplyMode,
    thread_key: String,
    messages: Vec<ReplyMessage>,
    own_emails: Vec<String>,
    recipients: Option<ReplyRecipients>,
    /// The addresses of the account that answers.
    from_picker: Entity<FromAccountPicker>,
    subject_edited: bool,
    editing_subject: bool,
    to: Entity<RecipientInput>,
    cc: Entity<RecipientInput>,
    /// Addresses added by hand in the `+` drawer.
    extra_to: Entity<RecipientInput>,
    extra_cc: Entity<RecipientInput>,
    bcc: Entity<RecipientInput>,
    /// How many people "Reply all" adds to the sender.
    others: usize,
    subject_focus: FocusHandle,
    /// Width of the card after the last layout.
    width: f32,
    /// The `+` drawer revealing the extra Cc/Bcc fields.
    show_extras: bool,
    /// Removed recipient chips, restorable via `↺` (shared with the inputs).
    removed_chips: Rc<RefCell<Vec<String>>>,
}

impl Composer for ReplyComposerCard {
    fn core(&self) -> &MailCore {
        &self.core
    }

    fn core_mut(&mut self) -> &mut MailCore {
        &mut self.core
    }

    fn envelope(&self, cx: &App) -> Envelope {
        // The computed recipients with those added by hand.
        let merged = |computed: &Entity<RecipientInput>, extra: &Entity<RecipientInput>| {
            let mut all = computed.read(cx).all_addresses();
            for address in extra.read(cx).all_addresses() {
                if !all.iter().any(|known| known.eq_ignore_ascii_case(&address)) {
                    all.push(address);
                }
            }
            all
        };
        let picker = self.from_picker.read(cx);
        Envelope {
            account_id: None,
            from_addr: picker
                .selected_account()
                .map(|sender| sender.email.clone())
                .unwrap_or_default(),
            written_as: picker.missing_sender().map(str::to_owned),
            to: merged(&self.to, &self.extra_to),
            cc: merged(&self.cc, &self.extra_cc),
            bcc: self.bcc.read(cx).all_addresses(),
            half_typed: self
                .recipient_fields()
                .iter()
                .any(|field| field.read(cx).is_half_typed()),
            thread_key: Some(self.thread_key.clone()),
            reply_to_message_id: self.recipients.as_ref().map(|r| r.reply_to_message_id),
        }
    }

    fn conversation(&self, _: &App) -> Vec<String> {
        let everybody = |message: &ReplyMessage| {
            let mut people = [&message.to[..], &message.cc, &message.reply_to].concat();
            people.extend(message.from_addr.clone());
            people
        };
        self.messages.iter().flat_map(everybody).collect()
    }

    fn address_fields(&self) -> Vec<Entity<RecipientInput>> {
        self.recipient_fields()
    }

    fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReplyComposerCard {
    pub fn new(
        env: ComposerEnv,
        thread_key: &str,
        messages: Vec<ReplyMessage>,
        own_emails: Vec<String>,
        mode: ReplyMode,
        cx: &mut Context<Self>,
    ) -> Self {
        let removed_chips: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let track = |removed: &Rc<RefCell<Vec<String>>>| {
            let removed = removed.clone();
            move |address: &str| removed.borrow_mut().push(address.to_owned())
        };
        let to = cx.new(|cx| {
            RecipientInput::new(env, cx)
                .fixed()
                .on_chip_removed(track(&removed_chips))
        });
        let cc = cx.new(|cx| {
            RecipientInput::new(env, cx)
                .fixed()
                .on_chip_removed(track(&removed_chips))
        });
        let extra_to = cx.new(|cx| RecipientInput::new(env, cx));
        let extra_cc = cx.new(|cx| RecipientInput::new(env, cx));
        let bcc = cx.new(|cx| RecipientInput::new(env, cx));
        let others = count_others(&messages, &own_emails);
        let mode = mode.for_others(others);
        let recipients = compute_reply_recipients(&messages, &own_emails, mode.scope());
        // ⌘⇧A toggles Reply vs Reply-All, ⌘↵ sends (port of the reply
        // composer shortcuts).
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-shift-a", ToggleReplyScope, None),
            gpui::KeyBinding::new("cmd-enter", ReplySend, None),
            gpui::KeyBinding::new("cmd-shift-enter", ReplySendLater, None),
        ]);
        let mut card = Self {
            core: MailCore::new(
                env,
                reply_note_slot(thread_key),
                FerrisVariant::Reply,
                StringKey::ComposerReplyPlaceholder,
                cx,
            ),
            focus: cx.focus_handle(),
            mode,
            thread_key: thread_key.to_owned(),
            messages,
            own_emails,
            recipients,
            from_picker: cx.new(|cx| FromAccountPicker::new(env, Vec::new(), cx).align_left()),
            subject_edited: false,
            editing_subject: false,
            to,
            cc,
            extra_to,
            extra_cc,
            bcc,
            others,
            subject_focus: cx.focus_handle(),
            width: 600.,
            show_extras: false,
            removed_chips,
        };
        card.reset_subject(cx);
        card.refill_recipients(cx);
        card
    }

    /// The addresses to choose from. Those of the account that is answered as:
    /// the reply belongs into its mailbox.
    pub(crate) fn set_senders(&self, senders: Vec<AccountSummary>, cx: &mut Context<Self>) {
        self.from_picker
            .update(cx, |picker, cx| picker.set_accounts(senders, cx));
        cx.notify();
    }

    pub(crate) fn sender_picker(&self) -> Entity<FromAccountPicker> {
        self.from_picker.clone()
    }

    pub fn mode(&self) -> ReplyMode {
        self.mode
    }

    pub fn recipient_input(&self, cc: bool) -> Entity<RecipientInput> {
        if cc { self.cc.clone() } else { self.to.clone() }
    }

    /// All address fields, for contact suggestions.
    pub(crate) fn recipient_fields(&self) -> Vec<Entity<RecipientInput>> {
        [
            &self.to,
            &self.cc,
            &self.extra_to,
            &self.extra_cc,
            &self.bcc,
        ]
        .map(Clone::clone)
        .to_vec()
    }

    /// Whether the `+` extras drawer (Cc/Bcc) is open.
    pub fn show_extras(&self) -> bool {
        self.show_extras
    }

    /// Toggles the `+` drawer revealing the extra Cc/Bcc fields.
    pub fn toggle_extras(&mut self, cx: &mut Context<Self>) {
        self.show_extras = !self.show_extras;
        cx.notify();
    }

    /// How many removed chips can be restored via `↺`.
    pub fn removed_count(&self) -> usize {
        self.removed_chips.borrow().len()
    }

    /// Restores the most recently removed recipient chip to the To field.
    pub fn restore_last_removed(&mut self, cx: &mut Context<Self>) -> bool {
        let address = self.removed_chips.borrow_mut().pop();
        let Some(address) = address else {
            return false;
        };
        self.to.update(cx, |input, cx| {
            input.add_chip(&address, cx);
        });
        cx.notify();
        true
    }

    /// Fills the recipient chips from the computed reply set.
    fn refill_recipients(&mut self, cx: &mut Context<Self>) {
        let recipients = self.recipients.clone();
        let (to, cc) = recipients.map(|r| (r.to, r.cc)).unwrap_or_default();
        self.to.update(cx, |field, cx| field.set_chips(&to, cx));
        self.cc.update(cx, |field, cx| field.set_chips(&cc, cx));
    }

    /// ⌘⇧A toggles Reply vs Reply-All (M80): the recipient set is recomputed.
    pub fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        self.set_mode(
            match self.mode {
                ReplyMode::ReplyAll => ReplyMode::Reply,
                _ => ReplyMode::ReplyAll,
            },
            cx,
        );
    }

    /// Whether "Reply all" reaches anyone besides the sender.
    pub fn has_others(&self) -> bool {
        self.others > 0
    }

    pub fn set_mode(&mut self, mode: ReplyMode, cx: &mut Context<Self>) {
        let mode = mode.for_others(self.others);
        if self.mode != mode {
            self.mode = mode;
            self.recompute(cx);
        }
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        self.recipients =
            compute_reply_recipients(&self.messages, &self.own_emails, self.mode.scope());
        if !self.subject_edited {
            self.reset_subject(cx);
        }
        self.refill_recipients(cx);
        cx.notify();
    }

    /// The editable subject toggle (audit A3): `None` semantics = the default
    /// "Re: …" subject; editing overrides it, resetting restores it.
    pub fn toggle_subject_editing(&mut self, cx: &mut Context<Self>) {
        self.editing_subject = !self.editing_subject;
        cx.notify();
    }

    /// Leaves the subject field. An empty subject brings the default back.
    fn finish_subject(&mut self, cx: &mut Context<Self>) {
        self.editing_subject = false;
        if self.core.subject.trim().is_empty() {
            self.reset_subject(cx);
        }
        cx.notify();
    }

    pub fn edit_subject(&mut self, subject: &str, cx: &mut Context<Self>) {
        self.core.subject = subject.to_owned();
        self.subject_edited = true;
        cx.notify();
    }

    pub fn reset_subject(&mut self, cx: &mut Context<Self>) {
        self.subject_edited = false;
        self.core.subject = self
            .recipients
            .as_ref()
            .map(|r| r.subject.clone())
            .unwrap_or_default();
        cx.notify();
    }

    /// Puts a stored reply back. Without stored recipients the computed ones
    /// stay.
    pub(crate) fn restore(
        &mut self,
        stored: &RestoredDraft,
        addressed: bool,
        cx: &mut Context<Self>,
    ) {
        if !addressed {
            self.core.restore_text(stored, cx);
            return;
        }
        self.core.restore(stored, cx);
        if let Some(from) = &stored.from {
            self.from_picker.update(cx, |picker, cx| {
                let account = picker.selected_id().unwrap_or_default();
                picker.select_sender(account, Some(from), cx);
            });
        }
        if stored.subject != self.core.subject {
            self.edit_subject(&stored.subject, cx);
        }
        for (field, addresses) in [
            (&self.to, &stored.to),
            (&self.cc, &stored.cc),
            (&self.bcc, &stored.bcc),
        ] {
            field.update(cx, |field, cx| field.set_chips(addresses, cx));
        }
    }
}

impl gpui::Render for ReplyComposerCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.core.env.palette();
        let editor_height = (f32::from(window.viewport_size().height) * 0.24).clamp(140., 420.);
        self.core
            .editor
            .update(cx, |editor, _| editor.set_min_height(editor_height));
        let actions = self.actions(cx);
        let card = cx.entity().downgrade();
        mail_core::frame(cx)
            .debug_selector(|| "reply-card".into())
            .track_focus(&self.focus)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .mt(px(14.))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ToggleReplyScope, _, cx| {
                this.toggle_scope(cx);
            }))
            .on_action(cx.listener(|this, _: &ReplySend, _, cx| this.send(cx)))
            .on_action(cx.listener(|this, _: &ReplySendLater, _, cx| this.send_later(cx)))
            .on_action(cx.listener(|this, _: &ReplyDiscard, _, cx| this.discard(cx)))
            .on_action(cx.listener(|this, _: &ToggleSubjectEdit, _, cx| {
                this.toggle_subject_editing(cx);
            }))
            .child(crate::ui_kit::measure_width(move |width, cx| {
                let _ = card.update(cx, |card, cx| {
                    if (card.width - width).abs() > 0.5 {
                        card.width = width;
                        cx.notify();
                    }
                });
            }))
            .child(self.render_recipients(cx))
            .child(mail_core::body(self, actions, window, cx))
    }
}

impl ReplyComposerCard {
    fn render_recipients(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.core.env;
        let look = env.look();
        let p = look.palette;
        let label = |text: &'static str| {
            div()
                .flex_none()
                .fs_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(p.text2))
                .child(text)
        };
        let small_button = |id: &'static str, tip: StringKey, active: bool, open: bool| {
            div()
                .debug_selector(move || id.into())
                .id(id)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(24.))
                .h(px(22.))
                .px(px(6.))
                .rounded(look.small())
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if active { p.accent } else { p.border }))
                .bg(rgb(if active {
                    p.accent
                } else if open {
                    p.hover
                } else {
                    p.app
                }))
                .text_color(rgb(if active { p.on_accent } else { p.text }))
                .hover(|el| if active { el } else { el.bg(rgb(p.hover)) })
                .fs_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .tooltip(tooltip_for(env.t(tip).to_owned(), None, env.language))
        };
        let choose_sender = self.from_picker.read(cx).accounts().len() > 1;
        let extras = [&self.extra_to, &self.extra_cc, &self.bcc]
            .iter()
            .map(|input| input.read(cx).chips().len())
            .sum::<usize>();
        let extra_row = |text: &'static str, input: &Entity<RecipientInput>| {
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .py(px(4.))
                .child(label(text).w(px(34.)).mt(px(3.)))
                .child(div().flex_1().min_w_0().child(input.clone()))
        };
        div()
            .debug_selector(|| "reply-head".into())
            .flex_none()
            .mx(px(2.))
            .mb(px(6.))
            .when(choose_sender, |el| {
                el.child(
                    div()
                        .debug_selector(|| "reply-from".into())
                        .mb(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(label(env.t(StringKey::ComposeFrom)))
                        .child(self.from_picker.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(label(env.t(StringKey::ReplyScopeLabel)))
                    .child(div().flex_1().min_w_0().child(self.to.clone()))
                    .when(self.removed_count() > 0, |el| {
                        el.child(
                            small_button(
                                "reply-restore-removed",
                                StringKey::ReplyRestoreRecipients,
                                false,
                                false,
                            )
                            .on_click(cx.listener(
                                |this, _: &gpui::ClickEvent, _, cx| {
                                    while this.restore_last_removed(cx) {}
                                },
                            ))
                            .child("↺"),
                        )
                    })
                    .when(self.others > 0 && self.mode != ReplyMode::Forward, |el| {
                        el.child(self.render_scope_toggle(cx))
                    })
                    .child(
                        small_button(
                            "reply-extras-toggle",
                            StringKey::ReplyExtraAria,
                            extras > 0,
                            self.show_extras,
                        )
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                            this.toggle_extras(cx);
                            if this.show_extras {
                                window.focus(&this.extra_to.read(cx).focus_handle(), cx);
                            }
                        }))
                        .child(if extras > 0 {
                            format!("+{extras}")
                        } else {
                            "+".to_owned()
                        }),
                    ),
            )
            .when(!self.cc.read(cx).chips().is_empty(), |el| {
                el.child(
                    div()
                        .mt(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(label("CC").text_color(rgb(p.accent)))
                        .child(div().flex_1().min_w_0().child(self.cc.clone())),
                )
            })
            .child(self.render_subject(cx))
            .when(self.show_extras, |el| {
                el.child(
                    div()
                        .mt(px(6.))
                        .child(extra_row(env.t(StringKey::ReplyExtraTo), &self.extra_to))
                        .child(extra_row(env.t(StringKey::ComposeCc), &self.extra_cc))
                        .child(extra_row(env.t(StringKey::ComposeBcc), &self.bcc)),
                )
            })
    }

    /// The switch between the sender only and everyone.
    fn render_scope_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.core.env.look();
        let p = look.palette;
        let all = self.mode == ReplyMode::ReplyAll;
        div()
            .debug_selector(|| "reply-scope-toggle".into())
            .id("reply-scope-toggle")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(24.))
            .cursor_pointer()
            .fs_xs()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(if all { p.text } else { p.text2 }))
            .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                this.toggle_scope(cx);
            }))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(self.core.env.t(StringKey::ReplyAllToggle))
                    .child(
                        div()
                            .text_color(rgb(if all { p.accent } else { p.text3 }))
                            .child(format!("+{}", self.others)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(26.))
                    .h(px(14.))
                    .p(px(1.))
                    .flex()
                    .items_center()
                    .rounded(look.control())
                    .border(px(1.5))
                    .border_color(rgb(if all { p.accent } else { p.border_strong }))
                    .bg(rgb(if all { p.accent } else { p.content }))
                    .when(all, |el| el.justify_end())
                    .child(div().size(px(8.)).rounded(look.control()).bg(rgb(if all {
                        p.app
                    } else {
                        p.text
                    }))),
            )
            .when(self.width >= 440., |el| {
                el.child(look.kbd("⌘⇧A").border_color(rgb(p.border)))
            })
    }

    /// The subject line: a text that turns into a field when clicked.
    fn render_subject(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.core.env.palette();
        let editing = self.editing_subject;
        div()
            .debug_selector(|| "reply-subject".into())
            .mt(px(5.))
            .flex()
            .items_center()
            .gap(px(10.))
            .fs_sm()
            .child(
                div()
                    .flex_none()
                    .fs_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text2))
                    .child(self.core.env.t(StringKey::ReplySubjectLabel)),
            )
            .child(
                div()
                    .debug_selector(|| "reply-subject-toggle".into())
                    .id("reply-subject-toggle")
                    .flex_1()
                    .min_w_0()
                    .cursor_text()
                    .text_color(rgb(if editing || self.subject_edited {
                        p.text
                    } else {
                        p.text2
                    }))
                    .map(|el| {
                        if editing {
                            el.border_b_1()
                                .border_color(rgb(p.accent))
                                .on_key_down(cx.listener(
                                    |this, event: &gpui::KeyDownEvent, window, cx| {
                                        let key = event.keystroke.key.as_str();
                                        if matches!(key, "enter" | "escape") {
                                            this.finish_subject(cx);
                                            window.focus(
                                                &this.core.editor.read(cx).focus_handle(),
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        }
                                    },
                                ))
                                .child(TextField::bound(
                                    &self.subject_focus,
                                    &self.core.subject,
                                    p,
                                    cx,
                                    |card, text, cx| card.edit_subject(text, cx),
                                ))
                        } else {
                            el.min_w_0()
                                .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                                    this.toggle_subject_editing(cx);
                                    window.focus(&this.subject_focus, cx);
                                }))
                                .tooltip(tooltip_for(
                                    self.core.env.t(StringKey::ReplySubjectEdit).to_owned(),
                                    None,
                                    self.core.env.language,
                                ))
                                .child(one_line(self.core.subject.clone()))
                        }
                    }),
            )
    }

    fn actions(&self, cx: &App) -> Actions {
        let env = self.core.env;
        let recipients = self.recipient_addresses(cx).len();
        Actions {
            prefix: "reply",
            send_label: if self.mode == ReplyMode::ReplyAll && recipients > 1 {
                let count = recipients.to_string();
                fmt(env.language, StringKey::SendToN, &[("n", count.as_str())]).into()
            } else {
                env.t(StringKey::ComposerSendReply).into()
            },
            addressed: recipients > 0,
            note: None,
            leave: Some(if self.core.has_content(cx) {
                StringKey::ComposerDiscard
            } else {
                StringKey::ComposerClose
            }),
            width: self.width,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn messages() -> Vec<ReplyMessage> {
        vec![
            ReplyMessage {
                id: 1,
                from_addr: Some("lena@ferripost.example".to_owned()),
                to: vec!["ferris@ferripost.example".to_owned()],
                cc: vec!["jonas@ferripost.example".to_owned()],
                reply_to: Vec::new(),
                subject: Some("Plan".to_owned()),
            },
            ReplyMessage {
                id: 2,
                from_addr: Some("ferris@ferripost.example".to_owned()),
                to: vec!["lena@ferripost.example".to_owned()],
                cc: Vec::new(),
                reply_to: Vec::new(),
                subject: Some("Re: Plan".to_owned()),
            },
        ]
    }

    fn own() -> Vec<String> {
        vec!["ferris@ferripost.example".to_owned()]
    }

    #[gpui::test]
    fn reply_card_renders_scopes_and_sends_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|window, cx| {
                let card = ReplyComposerCard::new(
                    env,
                    "thread-1",
                    messages(),
                    own(),
                    ReplyMode::Reply,
                    cx,
                );
                window.focus(&card.focus_handle(), cx);
                card
            });
            let events = Rc::new(RefCell::new(Vec::new()));
            let captured = events.clone();
            let _subscription = view.update(cx, |_, cx| {
                cx.subscribe_self(move |_, event: &ComposerEvent, _| {
                    captured.borrow_mut().push(event.clone());
                })
            });
            cx.run_until_parked();
            for selector in [
                "reply-card",
                "reply-subject",
                "reply-scope-toggle",
                "reply-subject-toggle",
                "ferris-bar",
                "editor-body",
                "reply-send",
                "reply-discard",
                "recipient-input",
            ] {
                assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
            }
            view.read_with(cx, |card, cx| {
                assert_eq!(card.subject(), "Re: Plan");
                assert_eq!(card.mode(), ReplyMode::Reply);
                // Reply (not all): only the last foreign sender is chipped.
                assert_eq!(card.recipient_input(false).read(cx).chips().len(), 1);
                assert!(card.recipient_input(true).read(cx).chips().is_empty());
            });

            // ⌘⇧A toggles Reply-All: the CC row fills with the other recipients.
            cx.dispatch_action(ToggleReplyScope);
            cx.run_until_parked();
            view.read_with(cx, |card, cx| {
                assert_eq!(card.mode(), ReplyMode::ReplyAll);
                assert_eq!(card.recipient_input(true).read(cx).chips().len(), 1);
                assert_eq!(
                    card.recipient_input(true).read(cx).chips()[0]
                        .address
                        .as_str(),
                    "jonas@ferripost.example"
                );
            });
            // The editable subject toggle overrides the default subject.
            view.update(cx, |card, cx| {
                card.toggle_subject_editing(cx);
                card.edit_subject("Re: Neuer Betreff", cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |card, _| {
                assert_eq!(card.subject(), "Re: Neuer Betreff");
            });

            // Send with the computed recipients.
            view.update(cx, |card, cx| {
                card.editor().update(cx, |editor, cx| {
                    editor.insert_text("Hallo Lena", cx);
                });
                card.send(cx);
            });
            cx.run_until_parked();
            {
                let captured = events.borrow();
                let send = captured
                    .iter()
                    .find_map(|event| match event {
                        ComposerEvent::Send(draft) => Some(draft),
                        _ => None,
                    })
                    .expect("send event");
                assert_eq!(send.to, ["lena@ferripost.example"]);
                assert_eq!(send.cc, ["jonas@ferripost.example"]);
                assert_eq!(send.subject, "Re: Neuer Betreff");
                assert_eq!(send.thread_key.as_deref(), Some("thread-1"));
                assert_eq!(send.reply_to_message_id, Some(2));
                assert!(send.html_body.contains("Hallo Lena"));
            }
        }
    }
}
