//! Checks the spelling while someone writes and offers corrections.

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::i18n::StringKey;
use gpui::{Context, Window, div, prelude::*, px, rgb};

use super::RichEditorView;
use crate::composer::spell::{
    DictionaryChecker, SpellChecker, SpellMark, SpellSession, strip_german_clitic,
};
use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;

/// Typing pauses this long before the text is checked.
pub(super) const SPELL_DELAY: Duration = Duration::from_millis(400);
/// The corrections stay open while the mouse moves to them.
const TIP_LINGER: Duration = Duration::from_millis(250);

/// Corrections for the misspelled word under the mouse.
pub(super) struct SpellTip {
    mark: SpellMark,
    at: gpui::Point<gpui::Pixels>,
    /// `None` while they are being looked up.
    suggestions: Option<Vec<String>>,
}

pub(super) struct Spelling {
    pub(super) checker: Option<Arc<dyn SpellChecker>>,
    pub(super) session: Arc<SpellSession>,
    pub(super) marks: Vec<SpellMark>,
    task: Option<gpui::Task<()>>,
    pub(super) tip: Option<SpellTip>,
    tip_hovered: bool,
    tip_task: Option<gpui::Task<()>>,
}

impl Spelling {
    pub(super) fn new() -> Self {
        Self {
            // Tests that need it bring their own.
            checker: (!cfg!(test)).then(DictionaryChecker::shared),
            session: SpellSession::shared(),
            marks: Vec::new(),
            task: None,
            tip: None,
            tip_hovered: false,
            tip_task: None,
        }
    }
}

impl RichEditorView {
    /// Checks the text once typing pauses, away from the main thread.
    pub(super) fn schedule_spell(&mut self, cx: &mut Context<Self>) {
        self.spelling.tip = None;
        let Some(checker) = self.spelling.checker.clone() else {
            return;
        };
        let session = self.spelling.session.clone();
        self.spelling.task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SPELL_DELAY).await;
            let Ok(text) = view.read_with(cx, |view, _| view.core.doc.to_plain_text().to_owned())
            else {
                return;
            };
            let checked = text.clone();
            let marks = cx
                .background_executor()
                .spawn(async move { session.find_misspellings(&checked, &*checker) })
                .await;
            let _ = view.update(cx, |view, cx| {
                if view.core.doc.to_plain_text() == text {
                    view.spelling.marks = marks;
                    cx.notify();
                }
            });
        }));
    }

    /// The marks to show: the word that is being typed is not finished yet.
    pub(super) fn shown_marks(&self, focused: bool) -> impl Iterator<Item = &SpellMark> {
        let cursor = focused.then(|| self.core.doc.cursor());
        self.spelling.marks.iter().filter(move |mark| {
            !self.core.locked && !cursor.is_some_and(|at| (mark.start..=mark.end).contains(&at))
        })
    }

    /// Opens the corrections when the mouse is over a marked word.
    pub(super) fn hover_word(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.spelling.marks.is_empty() && self.spelling.tip.is_none() {
            return;
        }
        let focused = self.core.focus.is_focused(window);
        let hit = self.shown_marks(focused).find_map(|mark| {
            let boxes = self.core.boxes(&(mark.start..mark.end));
            let area = boxes.iter().find(|area| area.contains(&event.position))?;
            Some((mark.clone(), area.bottom_left()))
        });
        let Some((mark, at)) = hit else {
            self.close_tip_soon(cx);
            return;
        };
        self.spelling.tip_task = None;
        if self
            .spelling
            .tip
            .as_ref()
            .is_some_and(|tip| tip.mark == mark)
        {
            return;
        }
        let word = strip_german_clitic(&mark.word).to_owned();
        self.spelling.tip = Some(SpellTip {
            mark: mark.clone(),
            at,
            suggestions: None,
        });
        cx.notify();
        let Some(checker) = self.spelling.checker.clone() else {
            return;
        };
        let found = cx
            .background_executor()
            .spawn(async move { checker.suggest(&word) });
        cx.spawn(async move |view, cx| {
            let found = found.await;
            let _ = view.update(cx, |view, cx| {
                if let Some(tip) = view.spelling.tip.as_mut().filter(|tip| tip.mark == mark) {
                    tip.suggestions = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_tip_soon(&mut self, cx: &mut Context<Self>) {
        if self.spelling.tip.is_none()
            || self.spelling.tip_hovered
            || self.spelling.tip_task.is_some()
        {
            return;
        }
        self.spelling.tip_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(TIP_LINGER).await;
            let _ = view.update(cx, |view, cx| {
                view.spelling.tip_task = None;
                if !view.spelling.tip_hovered {
                    view.close_tip(cx);
                }
            });
        }));
    }

    fn close_tip(&mut self, cx: &mut Context<Self>) {
        self.spelling.tip = None;
        self.spelling.tip_hovered = false;
        cx.notify();
    }

    fn correct_word(&mut self, correction: &str, cx: &mut Context<Self>) {
        if let Some(tip) = self.spelling.tip.take() {
            self.spelling.tip_hovered = false;
            self.spelling.marks.retain(|mark| *mark != tip.mark);
            self.with_document(
                |doc| {
                    doc.select(tip.mark.start..tip.mark.end);
                    doc.insert_text(correction);
                },
                cx,
            );
        }
    }

    fn ignore_word(&mut self, cx: &mut Context<Self>) {
        if let Some(tip) = &self.spelling.tip {
            let word = tip.mark.word.clone();
            self.spelling.session.ignore_word(&word);
            self.spelling.marks.retain(|mark| mark.word != word);
            self.close_tip(cx);
        }
    }

    pub(super) fn render_tip(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let tip = self.spelling.tip.as_ref()?;
        let p = self.env.palette();
        let row = |id: String, label: String| {
            div()
                .id(gpui::ElementId::from(gpui::SharedString::from(id.clone())))
                .debug_selector(move || id)
                .px_3()
                .py_1()
                .cursor_pointer()
                .hover(|el| el.bg(rgb(p.selected)))
                .child(label)
        };
        let list = div()
            .id("spell-tip")
            .debug_selector(|| "spell-tip".into())
            .occlude()
            .min_w(px(140.))
            .max_w(px(240.))
            .py(px(3.))
            .corner(6.)
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .fs_md()
            .text_color(rgb(p.text))
            .shadow_md()
            .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                view.spelling.tip_hovered = *hovered;
                if !hovered {
                    view.close_tip_soon(cx);
                }
            }))
            .children(tip.suggestions.iter().flatten().take(3).enumerate().map(
                |(index, suggestion)| {
                    let correction = suggestion.clone();
                    row(format!("spell-suggestion-{index}"), suggestion.clone()).on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            view.correct_word(&correction, cx);
                            cx.stop_propagation();
                        }),
                    )
                },
            ))
            .when(tip.suggestions.as_ref().is_some_and(Vec::is_empty), |el| {
                el.child(
                    div()
                        .px_3()
                        .py_1()
                        .italic()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::SpellNoSuggestions)),
                )
            })
            .child(
                row(
                    "spell-ignore".to_owned(),
                    self.env.t(StringKey::SpellIgnore).to_owned(),
                )
                .mt(px(3.))
                .border_t_1()
                .border_color(rgb(p.border))
                .fs_xs()
                .text_color(rgb(p.text2))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view, _, _, cx| {
                        view.ignore_word(cx);
                        cx.stop_propagation();
                    }),
                ),
            );
        let anchored = gpui::anchored()
            .position(tip.at + gpui::point(px(0.), px(3.)))
            .snap_to_window_with_margin(px(8.))
            .child(list);
        Some(gpui::deferred(anchored).into_any_element())
    }
}
