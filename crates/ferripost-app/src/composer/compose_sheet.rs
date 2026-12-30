//! The full new-message sheet.
//!
//! The head with the sender, To/CC/BCC (⌘⇧C/⌘⇧B) and the subject. The text,
//! its tools and the way to a finished mail are shared with the reply card
//! and live in [`super::mail_core`].

use crate::type_scale::TypeScale as _;

use ferripost_core::i18n::{StringKey, fmt};
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, px, rgb};

use super::ComposerEnv;
use super::ferris_bar::{FerrisVariant, NEW_NOTE_SLOT};
use super::from_picker::{AccountSummary, FROM_AUTOPILOT_NOTE_MS, FromAccountPicker};
use super::mail_core::{self, Actions, Composer, ComposerEvent, Envelope, MailCore};
use super::recipient_input::RecipientInput;
use super::reply_logic::forwarded_people;
use super::send_state::{ComposerPhase, RestoredDraft};
use crate::chrome::sidebar::tooltip_for;
use crate::text_edit::TextField;

impl gpui::EventEmitter<ComposerEvent> for ComposeSheet {}

actions!(
    ferripost,
    [
        ComposeSend,
        ComposeSendLater,
        ComposeDiscard,
        ToggleCc,
        ToggleBcc
    ]
);

/// The full new-message composer sheet.
pub struct ComposeSheet {
    core: MailCore,
    focus: FocusHandle,
    subject_focus: FocusHandle,
    from_picker: Entity<FromAccountPicker>,
    to: Entity<RecipientInput>,
    cc: Entity<RecipientInput>,
    bcc: Entity<RecipientInput>,
    show_cc: bool,
    show_bcc: bool,
    /// Why the sender changed by itself, for a few seconds.
    auto_note: Option<String>,
    _auto_note_task: Option<gpui::Task<()>>,
    /// Width of the sheet after the last layout.
    width: f32,
    scroll: gpui::ScrollHandle,
}

impl Composer for ComposeSheet {
    fn core(&self) -> &MailCore {
        &self.core
    }

    fn core_mut(&mut self) -> &mut MailCore {
        &mut self.core
    }

    fn envelope(&self, cx: &App) -> Envelope {
        let picker = self.from_picker.read(cx);
        let addresses = |field: &Entity<RecipientInput>| field.read(cx).all_addresses();
        Envelope {
            account_id: picker.selected_id(),
            from_addr: picker
                .selected_account()
                .map(|account| account.email.clone())
                .unwrap_or_default(),
            written_as: picker.missing_sender().map(str::to_owned),
            to: addresses(&self.to),
            cc: addresses(&self.cc),
            bcc: addresses(&self.bcc),
            half_typed: [&self.to, &self.cc, &self.bcc]
                .iter()
                .any(|field| field.read(cx).is_half_typed()),
            thread_key: None,
            reply_to_message_id: None,
        }
    }

    fn conversation(&self, cx: &App) -> Vec<String> {
        forwarded_people(self.core.editor.read(cx).document().to_plain_text())
    }

    fn address_fields(&self) -> Vec<Entity<RecipientInput>> {
        [&self.to, &self.cc, &self.bcc].map(Clone::clone).to_vec()
    }

    fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn subject_field(&self) -> Option<FocusHandle> {
        Some(self.subject_focus.clone())
    }
}

impl ComposeSheet {
    pub fn new(env: ComposerEnv, accounts: Vec<AccountSummary>, cx: &mut Context<Self>) -> Self {
        // ⌘↵ sends, ⌘⇧C/⌘⇧B expand the CC/BCC rows (port of the composer
        // shortcuts). The shell may re-scope these bindings when mounting.
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-enter", ComposeSend, Some("Compose")),
            gpui::KeyBinding::new("cmd-shift-enter", ComposeSendLater, Some("Compose")),
            gpui::KeyBinding::new("cmd-shift-c", ToggleCc, Some("Compose")),
            gpui::KeyBinding::new("cmd-shift-b", ToggleBcc, Some("Compose")),
        ]);
        let from_picker = cx.new(|cx| FromAccountPicker::new(env, accounts, cx));
        let to = cx.new(|cx| RecipientInput::new(env, cx).placeholder(StringKey::ComposeToPh));
        let cc = cx.new(|cx| RecipientInput::new(env, cx));
        let bcc = cx.new(|cx| RecipientInput::new(env, cx));
        Self {
            core: MailCore::new(
                env,
                NEW_NOTE_SLOT.to_owned(),
                FerrisVariant::New,
                StringKey::ComposerNewPlaceholder,
                cx,
            ),
            focus: cx.focus_handle(),
            subject_focus: cx.focus_handle(),
            from_picker,
            to,
            cc,
            bcc,
            show_cc: false,
            show_bcc: false,
            auto_note: None,
            _auto_note_task: None,
            width: 600.,
            scroll: gpui::ScrollHandle::new(),
        }
    }

    pub(crate) fn apply_env(&mut self, env: ComposerEnv, cx: &mut Context<Self>) {
        self.core.apply_env(env, cx);
        for input in [&self.to, &self.cc, &self.bcc] {
            input.update(cx, |v, cx| {
                v.env = env;
                cx.notify();
            });
        }
        self.from_picker.update(cx, |v, cx| {
            v.env = env;
            cx.notify();
        });
        cx.notify();
    }

    /// The addresses in the To field.
    pub fn to_addresses(&self, cx: &App) -> Vec<String> {
        self.to.read(cx).all_addresses()
    }

    pub fn set_subject(&mut self, subject: &str, cx: &mut Context<Self>) {
        self.core.subject = subject.to_owned();
        cx.notify();
    }

    pub fn from_picker(&self) -> Entity<FromAccountPicker> {
        self.from_picker.clone()
    }

    pub fn recipient_input(&self, field: RecipientField) -> Entity<RecipientInput> {
        match field {
            RecipientField::To => self.to.clone(),
            RecipientField::Cc => self.cc.clone(),
            RecipientField::Bcc => self.bcc.clone(),
        }
    }

    pub fn toggle_cc(&mut self, cx: &mut Context<Self>) {
        self.show_cc = !self.show_cc;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn shows_bcc(&self) -> bool {
        self.show_bcc
    }

    pub fn toggle_bcc(&mut self, cx: &mut Context<Self>) {
        self.show_bcc = !self.show_bcc;
        cx.notify();
    }

    /// Replaces what is in the compose view.
    pub(crate) fn start_draft(&mut self, draft: &RestoredDraft, cx: &mut Context<Self>) {
        self.clear_fields(cx);
        if let Some(account) = draft.account_id {
            self.from_picker.update(cx, |picker, cx| {
                picker.select_sender(account, draft.from.as_deref(), cx);
            });
        }
        self.core.subject = draft.subject.clone();
        self.core.restore(draft, cx);
        for (field, addresses) in [
            (&self.to, &draft.to),
            (&self.cc, &draft.cc),
            (&self.bcc, &draft.bcc),
        ] {
            field.update(cx, |field, cx| field.set_chips(addresses, cx));
        }
        self.show_cc = !draft.cc.is_empty();
        self.show_bcc = !draft.bcc.is_empty();
        self.core.phase = ComposerPhase::Ready;
        cx.notify();
    }

    pub(crate) fn clear_fields(&mut self, cx: &mut Context<Self>) {
        self.core.clear(cx);
        self.from_picker
            .update(cx, |picker, _| picker.forget_manual_choice());
        self.show_cc = false;
        self.show_bcc = false;
        for recipients in [&self.to, &self.cc, &self.bcc] {
            recipients.update(cx, |field, cx| {
                field.clear_chips(cx);
                field.set_text("", cx);
            });
        }
        cx.notify();
    }
}

/// Which recipient field to access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecipientField {
    To,
    Cc,
    Bcc,
}

impl gpui::Render for ComposeSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.core.env.palette();
        let editor_height = (f32::from(window.viewport_size().height) * 0.38).clamp(280., 560.);
        self.core
            .editor
            .update(cx, |editor, _| editor.set_min_height(editor_height));
        let sheet = cx.entity().downgrade();
        let actions = self.actions(cx);
        mail_core::frame(cx)
            .debug_selector(|| "compose-sheet".into())
            .id("compose-sheet")
            .track_focus(&self.focus)
            .key_context("Compose")
            .size_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(rgb(p.content))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &ComposeSend, _, cx| this.send(cx)))
            .on_action(cx.listener(|this, _: &ComposeSendLater, _, cx| this.send_later(cx)))
            .on_action(cx.listener(|this, _: &ComposeDiscard, _, cx| this.discard(cx)))
            .on_action(cx.listener(|this, _: &ToggleCc, window, cx| {
                this.show_cc = true;
                window.focus(&this.cc.read(cx).focus_handle(), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleBcc, window, cx| {
                this.show_bcc = true;
                window.focus(&this.bcc.read(cx).focus_handle(), cx);
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    // Fills the sheet, and grows past it with a long mail.
                    .flex_grow_1()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .px(px(if self.width < 480. { 28. } else { 48. }))
                    .pt(px(40.))
                    .pb(px(40.))
                    .child(crate::ui_kit::measure_width(move |width, cx| {
                        let _ = sheet.update(cx, |sheet, cx| {
                            if (sheet.width - width).abs() > 0.5 {
                                sheet.width = width;
                                cx.notify();
                            }
                        });
                    }))
                    .child(self.render_head())
                    .when_some(self.auto_note.clone(), |el, note| {
                        el.child(
                            div()
                                .debug_selector(|| "from-autopilot-note".into())
                                .mt(px(10.))
                                .fs_xs()
                                .text_color(rgb(p.accent))
                                .child(note),
                        )
                    })
                    .child(self.render_fields(cx))
                    .child(
                        mail_core::body(self, actions, window, cx)
                            .flex_grow_1()
                            .flex_shrink_0(),
                    ),
            )
            .child(crate::ui_kit::follow_requests(&self.scroll))
    }
}

impl ComposeSheet {
    fn render_head(&self) -> impl IntoElement {
        let p = self.core.env.palette();
        div()
            .debug_selector(|| "compose-head".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.))
            .gap_y(px(8.))
            .child(
                div()
                    .flex_none()
                    .fs_xl()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(self.core.env.t(StringKey::ComposeHead)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .fs_sm()
                    .text_color(rgb(p.text2))
                    .child(self.core.env.t(StringKey::ComposeSub)),
            )
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(self.core.env.t(StringKey::ComposeFrom)),
                    )
                    .child(self.from_picker.clone()),
            )
    }

    /// To, CC, BCC and subject, each on its own ruled line.
    fn render_fields(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.core.env.palette();
        let label = |key: StringKey| {
            div()
                .flex_none()
                .w(px(52.))
                .pt(px(4.))
                .fs_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .child(self.core.env.t(key))
        };
        let row = || {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .py(px(8.))
                .border_b_1()
                .border_color(rgb(p.border))
        };
        let quiet = |id: &'static str, label: &'static str, hint: StringKey| {
            div()
                .debug_selector(move || id.into())
                .id(id)
                .flex_none()
                .px(px(3.))
                .py(px(4.))
                .cursor_pointer()
                .fs_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(p.text2))
                .hover(|el| el.text_color(rgb(p.accent)))
                .tooltip(tooltip_for(
                    self.core.env.t(hint).to_owned(),
                    None,
                    self.core.env.language,
                ))
                .child(label)
        };
        let empty = |input: &Entity<RecipientInput>| {
            let input = input.read(cx);
            input.chips().is_empty() && input.text().is_empty()
        };
        let (no_cc, no_bcc) = (empty(&self.cc), empty(&self.bcc));
        let (cc_open, bcc_open) = (self.show_cc || !no_cc, self.show_bcc || !no_bcc);
        div()
            .mt(px(16.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(
                row()
                    .child(label(StringKey::ComposeTo))
                    .child(div().flex_1().min_w_0().child(self.to.clone()))
                    .when(!cc_open, |el| {
                        el.child(
                            quiet("toggle-cc", "+ CC", StringKey::ComposeRevealCcHint).on_click(
                                cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                                    this.toggle_cc(cx);
                                    window.focus(&this.cc.read(cx).focus_handle(), cx);
                                }),
                            ),
                        )
                    })
                    .when(!bcc_open, |el| {
                        el.child(
                            quiet("toggle-bcc", "+ BCC", StringKey::ComposeRevealBccHint).on_click(
                                cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                                    this.toggle_bcc(cx);
                                    window.focus(&this.bcc.read(cx).focus_handle(), cx);
                                }),
                            ),
                        )
                    }),
            )
            .when(cc_open, |el| {
                el.child(
                    row()
                        .child(label(StringKey::ComposeCc))
                        .child(div().flex_1().min_w_0().child(self.cc.clone()))
                        .when(no_cc, |el| {
                            el.child(quiet("hide-cc", "×", StringKey::ComposeHideCc).on_click(
                                cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.toggle_cc(cx)),
                            ))
                        }),
                )
            })
            .when(bcc_open, |el| {
                el.child(
                    row()
                        .child(label(StringKey::ComposeBcc))
                        .child(div().flex_1().min_w_0().child(self.bcc.clone()))
                        .when(no_bcc, |el| {
                            el.child(quiet("hide-bcc", "×", StringKey::ComposeHideBcc).on_click(
                                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                                    this.toggle_bcc(cx)
                                }),
                            ))
                        }),
                )
            })
            .child(
                row()
                    .debug_selector(|| "compose-subject-row".into())
                    .py(px(10.))
                    .child(label(StringKey::ComposeSubject))
                    .child(
                        div()
                            .id("compose-subject")
                            .debug_selector(|| "compose-subject".into())
                            .flex_1()
                            .min_w_0()
                            .fs_base()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(
                                TextField::bound(
                                    &self.subject_focus,
                                    &self.core.subject,
                                    p,
                                    cx,
                                    |sheet, text, cx| {
                                        sheet.core.subject = text.to_owned();
                                        cx.notify();
                                    },
                                )
                                .placeholder(self.core.env.t(StringKey::ComposeSubjectPh)),
                            ),
                    ),
            )
    }

    fn actions(&self, cx: &App) -> Actions {
        let to = self.to.read(cx);
        let addressed = !to.all_addresses().is_empty();
        let half_typed = !addressed && !to.text().trim().is_empty();
        Actions {
            prefix: "compose",
            send_label: self.core.env.t(StringKey::ComposerSendMessage).into(),
            addressed,
            note: if half_typed {
                Some(StringKey::ComposeCheckAddress)
            } else if self.core.subject.trim().is_empty() {
                Some(StringKey::ComposeNoSubject)
            } else {
                None
            },
            leave: self
                .core
                .has_content(cx)
                .then_some(StringKey::ComposerDiscard),
            width: self.width - 96.,
        }
    }

    /// Switches the sender to the account that last wrote to `address`,
    /// unless the sender was chosen by hand. Returns whether it switched.
    pub(crate) fn auto_switch_sender(
        &mut self,
        account: Option<i64>,
        address: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let switched = self
            .from_picker
            .update(cx, |picker, cx| picker.apply_autopilot(account, cx));
        if switched {
            let picker = self.from_picker.read(cx);
            let name = picker.selected_account().map(|a| a.name.clone());
            self.auto_note = Some(fmt(
                self.core.env.language,
                StringKey::ComposeAutoSwitched,
                &[
                    ("name", name.unwrap_or_default().as_str()),
                    ("addr", address),
                ],
            ));
            self._auto_note_task = Some(cx.spawn(async move |sheet, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(FROM_AUTOPILOT_NOTE_MS))
                    .await;
                let _ = sheet.update(cx, |sheet, cx| {
                    sheet.auto_note = None;
                    cx.notify();
                });
            }));
            cx.notify();
        }
        switched
    }
}
