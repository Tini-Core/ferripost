//! The waiting sheet.
//!
//! SILENCE callout + a working nudge composer ([`RichEditorView`], [`FerrisBar`],
//! [`DictationStrip`]) + the original sent mail (reusing `MailFrameView` /
//! `PlainTextBody` through [`OriginalMailBody`]). `⌘↵` sends the nudge, the
//! draft autosaves debounced through [`WaitingSheetEvent::SaveDraft`], and
//! "Stop waiting" (`D`) drops the follow-up. Once nudged today, the composer
//! is replaced by the "Nudged today" note.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Entity, FontWeight, Window, actions, div, px, rgb};

use crate::composer::{
    DictationStrip, FerrisBar, FerrisBarEvent, FerrisNoteStore, FerrisVariant, RichEditorView,
    nudge_note_slot,
};
use crate::reader::ReaderEnv;
use crate::reader::message_box::{MessageData, OriginalMailBody};
use crate::theme::Palette;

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

/// The hairline between sheet sections (the renderer's `.double-rule` is a
/// single 1px line — the second line was dropped as ornament).
pub fn hairline(p: &Palette) -> impl IntoElement {
    div()
        .border_t_1()
        .border_color(rgb(p.border))
        .w_full()
        .mt_4()
        .mb_4()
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
    /// Debounced nudge-draft autosave.
    SaveDraft { message_id: i64, body: String },
    /// `⌘D` or the mic button: start/stop dictating the nudge.
    DictateRequested,
    /// Ferris bar asked for a rewrite (forwarded from the embedded bar).
    Ferris(FerrisBarEvent),
}

impl gpui::EventEmitter<WaitingSheetEvent> for WaitingSheet {}

actions!(
    ferripost,
    [WaitingSendNudge, WaitingStopWaiting, WaitingDictate]
);

/// The waiting sheet for one follow-up.
pub struct WaitingSheet {
    pub(crate) env: ReaderEnv,
    item: Option<WaitingItem>,
    original: Option<Entity<OriginalMailBody>>,
    // ── Nudge composer (embedded composer building blocks) ──
    editor: Entity<RichEditorView>,
    ferris_bar: Entity<FerrisBar>,
    dictation: Entity<DictationStrip>,
    /// Keeps FerrisBar → WaitingSheet event forwarding alive.
    _ferris_subscription: Option<gpui::Subscription>,
}

impl WaitingSheet {
    pub fn new(env: ReaderEnv, item: Option<WaitingItem>, cx: &mut Context<Self>) -> Self {
        let composer_env = env.composer_env();
        let original = item.as_ref().map(|item| {
            cx.new(|cx| OriginalMailBody::new(env.clone(), item.source.as_ref(), item.loading, cx))
        });
        let editor = cx.new(|cx| RichEditorView::new(composer_env, cx));
        let ferris_notes = cx.new(|_| FerrisNoteStore::new());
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
                cx,
            )
        });
        let dictation = cx.new(|cx| DictationStrip::new(composer_env, cx));
        // ⌘↵ sends the nudge, D stops waiting, ⌘D dictates (port of the
        // waiting-view keymap; a bare Enter never sends).
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-enter", WaitingSendNudge, Some("WaitingSheet")),
            gpui::KeyBinding::new("d", WaitingStopWaiting, Some("WaitingSheet")),
            gpui::KeyBinding::new("cmd-d", WaitingDictate, Some("WaitingSheet")),
        ]);
        let mut sheet = Self {
            env,
            item,
            original,
            editor,
            ferris_bar,
            dictation,
            _ferris_subscription: None,
        };
        sheet.wire_ferris_bar(cx);
        sheet
    }

    /// Forwards the embedded FerrisBar's events as [`WaitingSheetEvent::Ferris`].
    fn wire_ferris_bar(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        self._ferris_subscription = Some(cx.subscribe(&self.ferris_bar, move |_, _, event, cx| {
            let _ = weak.update(cx, |_, cx| {
                cx.emit(WaitingSheetEvent::Ferris(event.clone()));
            });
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
        self.sync_ferris_has_text(cx);
        cx.notify();
    }

    /// The currently displayed follow-up item, if any.
    pub fn current_item(&self) -> Option<&WaitingItem> {
        self.item.as_ref()
    }

    /// Syncs the embedded FerrisBar's `has_text` flag from the nudge editor.
    pub fn sync_ferris_has_text(&mut self, cx: &mut Context<Self>) {
        let has_text = !self.draft_text(cx).trim().is_empty();
        self.ferris_bar.update(cx, |bar, cx| {
            bar.set_has_text(has_text, cx);
        });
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

    /// Emits the debounced draft save for the current item.
    pub fn save_draft(&mut self, cx: &mut Context<Self>) {
        let Some(item) = &self.item else {
            return;
        };
        if item.nudged_today {
            return;
        }
        let body = self.draft_text(cx);
        // Respect the column's contract limit (nudge_draft, max 10,000 chars).
        let body: String = body.chars().take(10_000).collect();
        cx.emit(WaitingSheetEvent::SaveDraft {
            message_id: item.message_id,
            body,
        });
    }
}

impl Render for WaitingSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let Some(item) = self.item.clone() else {
            return div()
                .id("waiting-sheet-empty")
                .debug_selector(|| "waiting-sheet".into())
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .debug_selector(|| "waiting-sheet-empty".into())
                        .text_lg()
                        .text_color(rgb(p.text2))
                        .child(self.env.t(StringKey::WaitingEmpty)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::WaitingEmptySub)),
                );
        };

        let subject = item.subject.clone().unwrap_or_else(|| "—".to_owned());
        let to = item
            .to_addrs
            .first()
            .cloned()
            .unwrap_or_else(|| "?".to_owned());
        let days = item.days_waiting;
        let d = days.to_string();
        let sent = if days == 0 {
            self.env.t(StringKey::SentToday).to_owned()
        } else {
            self.env.fmt(StringKey::SentDaysAgo, &[("d", &d)])
        };
        let silence_line = if days == 0 {
            self.env.t(StringKey::SilenceToday).to_owned()
        } else {
            self.env.fmt(StringKey::SilenceLine, &[("d", &d)])
        };
        let nudged_today = item.nudged_today;
        let editor_focus = self.editor.read(cx).focus_handle();

        div()
            .id("waiting-sheet")
            .debug_selector(|| "waiting-sheet".into())
            .track_focus(&editor_focus)
            .key_context("WaitingSheet")
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .overflow_y_scroll()
            .on_action(cx.listener(|this, _: &WaitingSendNudge, _, cx| {
                this.send_nudge(cx);
            }))
            .on_action(cx.listener(|this, _: &WaitingStopWaiting, _, cx| {
                this.stop_waiting(cx);
            }))
            .on_action(cx.listener(|_, _: &WaitingDictate, _, cx| {
                cx.emit(WaitingSheetEvent::DictateRequested);
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .max_w(px(680.))
                    .pt_6()
                    .px_7()
                    .pb_7()
                    .child(
                        div()
                            .debug_selector(|| "waiting-sheet-subject".into())
                            .text_xl()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(subject),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_sm()
                            .text_color(rgb(p.text3))
                            .child(format!("{} {to} · {sent}", self.env.t(StringKey::YouArrow))),
                    )
                    // SILENCE callout.
                    .child(
                        div()
                            .debug_selector(|| "silence-callout".into())
                            .mt_4()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_1()
                            .border_color(rgb(p.accent))
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.accent))
                                    .child(self.env.t(StringKey::Silence)),
                            )
                            .child(div().italic().text_color(rgb(p.text2)).child(silence_line)),
                    )
                    .child(hairline(p))
                    // Nudge composer (when not yet nudged today).
                    .when(!nudged_today, |el| {
                        el.child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.accent))
                                        .child(self.env.t(StringKey::NudgeLabel)),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(p.text3))
                                        .child(self.env.t(StringKey::NudgeSub)),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "nudge-composer".into())
                                .mt_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(self.ferris_bar.clone())
                                .child(self.dictation.clone())
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .min_h(px(80.))
                                        .child(self.editor.clone()),
                                )
                                .child(
                                    div()
                                        .mt_2()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .id("nudge-button")
                                                .debug_selector(|| "nudge-button".into())
                                                .cursor_pointer()
                                                .px_3()
                                                .py_1()
                                                .rounded_md()
                                                .bg(rgb(p.accent))
                                                .text_sm()
                                                .text_color(rgb(p.on_accent))
                                                .on_click(cx.listener(
                                                    |this, _: &gpui::ClickEvent, _, cx| {
                                                        this.send_nudge(cx);
                                                    },
                                                ))
                                                .child(format!(
                                                    "{} ⌘↵",
                                                    self.env.t(StringKey::SendNudge)
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id("stop-waiting-button")
                                                .debug_selector(|| "stop-waiting-button".into())
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .text_sm()
                                                .text_color(rgb(p.text3))
                                                .on_click(cx.listener(
                                                    |this, _: &gpui::ClickEvent, _, cx| {
                                                        this.stop_waiting(cx);
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .px_1()
                                                        .border_1()
                                                        .border_color(rgb(p.border))
                                                        .rounded_md()
                                                        .text_xs()
                                                        .child("D"),
                                                )
                                                .child(self.env.t(StringKey::StopWaiting)),
                                        ),
                                ),
                        )
                    })
                    .when(nudged_today, |el| {
                        el.child(
                            div()
                                .debug_selector(|| "nudged-today-note".into())
                                .mt_4()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .border_1()
                                .border_dashed()
                                .border_color(rgb(p.border))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(p.accent))
                                        .child(self.env.t(StringKey::NudgedToday)),
                                )
                                .child(
                                    div()
                                        .italic()
                                        .text_color(rgb(p.text2))
                                        .child(self.env.t(StringKey::NudgedNote)),
                                ),
                        )
                    })
                    .child(hairline(p))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text3))
                            .child(self.env.t(StringKey::OriginalSentMail)),
                    )
                    .child(
                        div()
                            .mt_2()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.raised))
                            .when_some(self.original.clone(), |el, original| el.child(original)),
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
        assert!(cx.debug_bounds("nudge-button").is_some());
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
        assert!(cx.debug_bounds("nudge-button").is_none());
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

        // Save draft emits SaveDraft with the current body.
        view.update(cx, |sheet, cx| {
            sheet.save_draft(cx);
        });
        cx.run_until_parked();
        {
            let captured = events.borrow();
            assert!(
                captured
                    .iter()
                    .any(|e| matches!(e, WaitingSheetEvent::SaveDraft { message_id: 42, .. }))
            );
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
