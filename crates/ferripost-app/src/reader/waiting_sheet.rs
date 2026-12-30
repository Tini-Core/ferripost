//! The waiting sheet.
//!
//! SILENCE callout + a working nudge composer ([`RichEditorView`], [`FerrisBar`],
//! [`DictationStrip`]) + the original sent mail (reusing `MailFrameView` /
//! `PlainTextBody` through [`OriginalMailBody`]). `⌘↵` sends the nudge, the
//! draft is saved by the shell shortly after the last change, and
//! "Stop waiting" (`D`) drops the follow-up. Once nudged today, the composer
//! is replaced by the "Nudged today" note.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Entity, FontWeight, Window, actions, div, px, rgb};

use crate::composer::parts::{ActionRow, ComposerAction};
use crate::composer::{
    DictationState, DictationStrip, FerrisBar, FerrisBarEvent, FerrisNoteStore, FerrisVariant,
    RichEditorView, nudge_note_slot,
};
use crate::overlays::sheet_empty;
use crate::reader::ReaderEnv;
use crate::reader::message_box::{MessageData, OriginalMailBody};
use crate::reader::sheet_parts::{hairline, sheet, sheet_label, sheet_page, sheet_title};
use crate::theme::Palette;
use crate::ui_kit::{Look, measure_width};

/// One waiting follow-up: a sent mail nobody has answered yet.
#[derive(Clone, Default)]
pub struct WaitingItem {
    /// The message ID of the sent mail (drives the nudge slot and events).
    pub message_id: i64,
    pub subject: Option<String>,
    pub to_addrs: Vec<String>,
    pub days_waiting: u32,
    pub nudged_today: bool,
    pub source: Option<MessageData>,
    pub loading: bool,
}

/// Events the waiting sheet emits to the shell.
#[derive(Clone, Debug, PartialEq)]
pub enum WaitingSheetEvent {
    /// `⌘↵` or the Send button: send the nudge for `message_id`.
    SendNudge {
        message_id: i64,
        body_text: String,
        body_html: String,
    },
    /// "Stop waiting" (`D`): drop the follow-up for `message_id`.
    StopWaiting(i64),
    /// `⌘D` or the mic button: start/stop dictating the nudge.
    DictateRequested,
    /// Ferris bar asked for a rewrite (forwarded from the embedded bar).
    Ferris(FerrisBarEvent),
}

impl gpui::EventEmitter<WaitingSheetEvent> for WaitingSheet {}

actions!(ferripost, [WaitingSendNudge, WaitingDictate]);

/// The waiting sheet for one follow-up.
pub struct WaitingSheet {
    pub(crate) env: ReaderEnv,
    item: Option<WaitingItem>,
    original: Option<Entity<OriginalMailBody>>,
    // ── Nudge composer (embedded composer building blocks) ──
    editor: Entity<RichEditorView>,
    ferris_bar: Entity<FerrisBar>,
    dictation: Entity<DictationStrip>,
    /// Width of the composer, measured while drawing.
    width: f32,
    /// Keeps FerrisBar → WaitingSheet event forwarding alive.
    _ferris_subscription: Option<gpui::Subscription>,
}

impl WaitingSheet {
    pub fn new(env: ReaderEnv, item: Option<WaitingItem>, cx: &mut Context<Self>) -> Self {
        let composer_env = env.composer_env();
        let original = item.as_ref().map(|item| {
            cx.new(|cx| OriginalMailBody::new(env.clone(), item.source.as_ref(), item.loading, cx))
        });
        let editor = cx.new(|cx| {
            let mut editor = RichEditorView::new(composer_env, cx);
            editor.set_placeholder(composer_env.t(StringKey::ComposerNudgePlaceholder));
            editor
        });
        let ferris_notes = FerrisNoteStore::shared(cx);
        let slot = item
            .as_ref()
            .map(|item| nudge_note_slot(item.message_id))
            .unwrap_or_else(|| nudge_note_slot(0));
        let ferris_bar = cx.new(|cx| {
            FerrisBar::new(
                composer_env,
                ferris_notes.clone(),
                &slot,
                FerrisVariant::Nudge,
                editor.clone(),
                cx,
            )
        });
        let dictation = cx.new(|cx| DictationStrip::new(composer_env, cx));
        // ⌘↵ sends the nudge, ⌘D dictates (port of the
        // waiting-view keymap; a bare Enter never sends).
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-enter", WaitingSendNudge, Some("WaitingSheet")),
            gpui::KeyBinding::new("cmd-d", WaitingDictate, Some("WaitingSheet")),
        ]);
        let mut sheet = Self {
            env,
            item,
            original,
            editor,
            ferris_bar,
            dictation,
            width: 0.,
            _ferris_subscription: None,
        };
        sheet.wire_ferris_bar(cx);
        sheet
    }

    /// Forwards the embedded FerrisBar's events as [`WaitingSheetEvent::Ferris`].
    fn wire_ferris_bar(&mut self, cx: &mut Context<Self>) {
        self._ferris_subscription = Some(cx.subscribe(&self.ferris_bar, |_, _, event, cx| {
            cx.emit(WaitingSheetEvent::Ferris(event.clone()));
        }));
    }

    /// Replaces the shown follow-up (the shell pushes the selected item).
    pub fn set_item(&mut self, item: Option<WaitingItem>, cx: &mut Context<Self>) {
        self.original = item.as_ref().map(|item| {
            cx.new(|cx| {
                OriginalMailBody::new(self.env.clone(), item.source.as_ref(), item.loading, cx)
            })
        });
        let next_slot = item
            .as_ref()
            .map(|i| nudge_note_slot(i.message_id))
            .unwrap_or_else(|| nudge_note_slot(0));
        self.item = item;
        self.ferris_bar.update(cx, |bar, cx| {
            bar.set_slot(next_slot, cx);
        });
        cx.notify();
    }

    /// The currently displayed follow-up item, if any.
    pub fn current_item(&self) -> Option<&WaitingItem> {
        self.item.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.item.is_none()
    }

    pub fn editor(&self) -> Entity<RichEditorView> {
        self.editor.clone()
    }

    pub fn ferris_bar(&self) -> Entity<FerrisBar> {
        self.ferris_bar.clone()
    }

    pub fn dictation(&self) -> Entity<DictationStrip> {
        self.dictation.clone()
    }

    /// The current nudge draft text (for debounced autosave).
    pub fn draft_text(&self, cx: &App) -> String {
        self.editor.read(cx).document().to_plain_text().to_owned()
    }

    /// `⌘↵` / Send: emits [`WaitingSheetEvent::SendNudge`] when there is a
    /// draft and the follow-up was not nudged today.
    pub fn send_nudge(&mut self, cx: &mut Context<Self>) {
        let Some(item) = &self.item else {
            return;
        };
        if item.nudged_today {
            return;
        }
        let message_id = item.message_id;
        let body_text = self.draft_text(cx);
        if body_text.trim().is_empty() {
            return;
        }
        let body_html = self.editor.read(cx).document().to_safe_html();
        cx.emit(WaitingSheetEvent::SendNudge {
            message_id,
            body_text,
            body_html,
        });
    }

    /// "Stop waiting" (`D`): emits [`WaitingSheetEvent::StopWaiting`].
    pub fn stop_waiting(&mut self, cx: &mut Context<Self>) {
        let Some(item) = &self.item else {
            return;
        };
        let message_id = item.message_id;
        cx.emit(WaitingSheetEvent::StopWaiting(message_id));
    }
}

impl WaitingSheet {
    /// The composer for the reminder, with the same parts as a reply.
    fn nudge_composer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (f32::from(window.viewport_size().height) * 0.24).clamp(140., 420.);
        self.editor
            .update(cx, |editor, _| editor.set_min_height(height));
        let env = self.env.composer_env();
        let p = env.palette();
        let editor = self.editor.read(cx);
        let has_text = !editor.document().to_plain_text().trim().is_empty();
        let dictation = self.dictation.read(cx).state();
        let actions = ActionRow {
            env,
            prefix: "nudge",
            send_label: env.t(StringKey::SendNudge).into(),
            can_send: has_text,
            listening: dictation == DictationState::Listening,
            busy: dictation == DictationState::Transcribing || self.ferris_bar.read(cx).is_busy(),
            later: false,
            template: false,
            attach: false,
            format_open: editor.is_format_bar_visible(),
            note: self
                .ferris_bar
                .read(cx)
                .unused_hint(cx)
                .map(|note| env.t(note)),
            leave: None,
            width: self.width,
        };
        let (sheet, measured) = (cx.weak_entity(), cx.weak_entity());
        div()
            .debug_selector(|| "nudge-composer".into())
            .relative()
            .mt(px(10.))
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(if editor.focus_handle().is_focused(window) {
                p.accent
            } else {
                p.border
            }))
            .child(measure_width(move |width, cx| {
                let _ = measured.update(cx, |sheet, cx| {
                    if sheet.width != width {
                        sheet.width = width;
                        cx.notify();
                    }
                });
            }))
            .child(self.ferris_bar.clone())
            .child(self.editor.clone())
            .child(self.dictation.clone())
            .child(actions.render(move |action, _, cx| {
                let _ = sheet.update(cx, |sheet, cx| match action {
                    ComposerAction::Send => sheet.send_nudge(cx),
                    ComposerAction::Dictate => cx.emit(WaitingSheetEvent::DictateRequested),
                    ComposerAction::Format => sheet
                        .editor
                        .update(cx, |editor, cx| editor.toggle_format_bar(cx)),
                    ComposerAction::Template
                    | ComposerAction::SendLater
                    | ComposerAction::Attach
                    | ComposerAction::Leave => {}
                });
            }))
    }

    /// "Stop waiting" with its key.
    fn stop_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let look = Look::new(self.env.theme, p);
        div()
            .id("stop-waiting-button")
            .debug_selector(|| "stop-waiting-button".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .min_h(px(34.))
            .px(px(11.))
            .border_1()
            .border_color(rgb(p.border))
            .rounded(look.control())
            .cursor_pointer()
            .fs_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.text2))
            .hover(|el| el.bg(rgb(p.selected)).text_color(rgb(p.text)))
            .on_click(cx.listener(|this, _, _, cx| this.stop_waiting(cx)))
            .child(look.kbd("D"))
            .child(self.env.t(StringKey::StopWaiting))
    }
}

/// A framed line with a short label and an italic sentence.
fn callout(selector: &'static str, label: &'static str, text: String, p: &Palette) -> gpui::Div {
    div()
        .debug_selector(move || selector.into())
        .mt(px(16.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(8.))
        .border_1()
        .line_tight()
        .child(
            div()
                .flex_none()
                .fs_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.accent))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .fs_md()
                .italic()
                .text_color(rgb(p.text2))
                .child(text),
        )
}

impl Render for WaitingSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let env = &self.env;
        let p = env.palette();
        let Some(item) = &self.item else {
            return sheet("waiting-sheet").child(
                div()
                    .debug_selector(|| "waiting-sheet-empty".into())
                    .flex()
                    .flex_1()
                    .child(sheet_empty(
                        env.t(StringKey::WaitingEmpty),
                        env.t(StringKey::WaitingEmptySub),
                        p,
                    )),
            );
        };

        let to = item.to_addrs.first().map_or("?", String::as_str);
        let days = item.days_waiting.to_string();
        let since = |today, ago| match item.days_waiting {
            0 => env.t(today).to_owned(),
            _ => env.fmt(ago, &[("d", &days)]),
        };
        let sent = since(StringKey::SentToday, StringKey::SentDaysAgo);
        let silence = since(StringKey::SilenceToday, StringKey::SilenceLine);
        let nudged_today = item.nudged_today;
        let head = div()
            .flex()
            .items_baseline()
            .gap(px(8.))
            .mt(px(14.))
            .line_tight()
            .child(
                div()
                    .fs_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.accent))
                    .child(env.t(StringKey::NudgeLabel)),
            )
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(p.text2))
                    .child(env.t(StringKey::NudgeSub)),
            );
        let editor_focus = self.editor.read(cx).focus_handle();

        sheet("waiting-sheet")
            .track_focus(&editor_focus)
            .key_context("WaitingSheet")
            .on_action(cx.listener(|this, _: &WaitingSendNudge, _, cx| this.send_nudge(cx)))
            .on_action(cx.listener(|_, _: &WaitingDictate, _, cx| {
                cx.emit(WaitingSheetEvent::DictateRequested);
            }))
            .child(
                sheet_page()
                    .child(sheet_title(
                        "waiting-sheet-subject",
                        item.subject.clone().unwrap_or_else(|| "—".to_owned()),
                        p,
                    ))
                    .child(
                        sheet_label(format!("{} {to} · {sent}", env.t(StringKey::YouArrow)), p)
                            .mt(px(5.)),
                    )
                    .child(
                        callout("silence-callout", env.t(StringKey::Silence), silence, p)
                            .border_color(rgb(p.accent)),
                    )
                    .child(hairline(p).mt(px(18.)))
                    .map(|el| {
                        if nudged_today {
                            el.child(
                                callout(
                                    "nudged-today-note",
                                    env.t(StringKey::NudgedToday),
                                    env.t(StringKey::NudgedNote).to_owned(),
                                    p,
                                )
                                .border_dashed()
                                .border_color(rgb(p.border)),
                            )
                        } else {
                            el.child(head)
                                .child(self.nudge_composer(window, cx))
                                .child(div().flex().mt(px(18.)).child(self.stop_button(cx)))
                        }
                    })
                    .child(hairline(p).mt(px(20.)))
                    .child(sheet_label(self.env.t(StringKey::OriginalSentMail), p).mt(px(14.)))
                    .child(
                        div()
                            .mt(px(8.))
                            .px(px(14.))
                            .py(px(12.))
                            .children(self.original.clone()),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    fn item(days_waiting: u32, nudged_today: bool) -> WaitingItem {
        WaitingItem {
            message_id: 42,
            subject: Some("Proposal".to_owned()),
            to_addrs: vec!["anna@example.com".to_owned()],
            days_waiting,
            nudged_today,
            source: Some(MessageData::text("the original sent mail")),
            loading: false,
        }
    }

    #[gpui::test]
    fn waiting_sheet_renders_silence_callout_and_original(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| WaitingSheet::new(env(), Some(item(3, false)), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("waiting-sheet").is_some());
        assert!(cx.debug_bounds("waiting-sheet-subject").is_some());
        assert!(cx.debug_bounds("silence-callout").is_some());
        assert!(cx.debug_bounds("nudge-composer").is_some());
        assert!(cx.debug_bounds("nudge-send").is_some());
        assert!(cx.debug_bounds("stop-waiting-button").is_some());
        assert!(cx.debug_bounds("ferris-bar").is_some());
        assert!(cx.debug_bounds("original-mail-body").is_some());
        assert!(cx.debug_bounds("nudged-today-note").is_none());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));
    }

    #[gpui::test]
    fn waiting_sheet_shows_nudged_note_instead_of_composer(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| WaitingSheet::new(env(), Some(item(0, true)), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("nudged-today-note").is_some());
        assert!(cx.debug_bounds("nudge-composer").is_none());
        assert!(cx.debug_bounds("nudge-send").is_none());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));
    }

    #[gpui::test]
    fn waiting_sheet_empty_state(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| WaitingSheet::new(env(), None, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("waiting-sheet-empty").is_some());
        view.read_with(cx, |view, _| assert!(view.is_empty()));
    }

    #[gpui::test]
    fn waiting_sheet_send_nudge_emits_event_with_draft(cx: &mut TestAppContext) {
        let events: Rc<RefCell<Vec<WaitingSheetEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let (view, cx) =
            cx.add_window_view(|_, cx| WaitingSheet::new(env(), Some(item(3, false)), cx));
        let _sub = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &WaitingSheetEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        cx.run_until_parked();

        // Empty draft: no send.
        view.update(cx, |sheet, cx| {
            sheet.send_nudge(cx);
        });
        cx.run_until_parked();
        assert!(events.borrow().is_empty());

        // With a draft: SendNudge carries the message id and bodies.
        view.update(cx, |sheet, cx| {
            sheet.editor().update(cx, |editor, cx| {
                editor.insert_text("Following up on my proposal", cx);
            });
        });
        cx.run_until_parked();
        view.update(cx, |sheet, cx| {
            sheet.send_nudge(cx);
        });
        cx.run_until_parked();
        {
            let captured = events.borrow();
            assert_eq!(captured.len(), 1);
            match captured[0].clone() {
                WaitingSheetEvent::SendNudge {
                    message_id,
                    body_text,
                    ..
                } => {
                    assert_eq!(message_id, 42);
                    assert!(body_text.contains("Following up"));
                }
                other => panic!("expected SendNudge, got {other:?}"),
            }
        }

        // Stop waiting emits StopWaiting(42).
        view.update(cx, |sheet, cx| {
            sheet.stop_waiting(cx);
        });
        cx.run_until_parked();
        {
            let captured = events.borrow();
            assert!(captured.contains(&WaitingSheetEvent::StopWaiting(42)));
        }
    }

    #[gpui::test]
    fn waiting_sheet_renders_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let (view, cx) =
                    cx.add_window_view(|_, cx| WaitingSheet::new(env, Some(item(5, false)), cx));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("waiting-sheet").is_some(),
                    "{theme:?} {mode:?}"
                );
                assert!(cx.debug_bounds("silence-callout").is_some());
                view.read_with(cx, |view, _| assert!(!view.is_empty()));
            }
        }
    }
}
