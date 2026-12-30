//! A plain text input for forms.

use crate::corners::Corners as _;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;
use std::rc::Rc;

use gpui::{
    App, Context, ElementId, FocusHandle, IntoElement, Pixels, RenderOnce, SharedString, Window,
    div, prelude::*, px, rgb,
};

use super::{StyledRun, TextCore, TextHost, TextLook, mark_composition, plain_run, text_area};
use crate::composer::RichDocument;
use crate::theme::Palette;

type OnChange = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// A text input whose value belongs to the view around it: pass the current
/// value on every render and take the new one in `on_change`. The cursor and
/// the undo history live as long as the element is shown.
#[derive(IntoElement)]
pub struct TextField {
    id: ElementId,
    value: String,
    palette: &'static Palette,
    placeholder: SharedString,
    placeholder_color: Option<u32>,
    focus: Option<FocusHandle>,
    multiline: bool,
    min_height: Option<f32>,
    boxed: bool,
    compact: bool,
    filled: bool,
    square: bool,
    outlined: Option<Look>,
    max_chars: usize,
    on_change: Option<OnChange>,
}

impl TextField {
    pub fn new(id: impl Into<ElementId>, value: &str, palette: &'static Palette) -> Self {
        Self {
            id: id.into(),
            value: value.to_owned(),
            palette,
            placeholder: SharedString::default(),
            placeholder_color: None,
            focus: None,
            multiline: false,
            min_height: None,
            boxed: false,
            compact: false,
            filled: false,
            square: false,
            outlined: None,
            max_chars: 4096,
            on_change: None,
        }
    }

    /// A field that keeps its text in the view around it.
    pub fn bound<V: 'static>(
        focus: &FocusHandle,
        value: &str,
        palette: &'static Palette,
        cx: &Context<V>,
        set: impl Fn(&mut V, &str, &mut Context<V>) + 'static,
    ) -> Self {
        let view = cx.weak_entity();
        Self::new(focus, value, palette)
            .focus_handle(focus)
            .on_change(move |text, _, cx| {
                let _ = view.update(cx, |view, cx| {
                    set(view, text, cx);
                    cx.notify();
                });
            })
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// The color of the placeholder, for fields on a tinted surface.
    pub fn placeholder_color(mut self, color: u32) -> Self {
        self.placeholder_color = Some(color);
        self
    }

    pub fn focus_handle(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// Enter starts a new line.
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    /// The least height of a box with several lines.
    pub fn min_height(mut self, height: f32) -> Self {
        self.min_height = Some(height);
        self
    }

    /// Draws the box that inputs in forms have.
    pub fn boxed(mut self) -> Self {
        self.boxed = true;
        self
    }

    /// The box in the size of the selects beside it.
    pub fn compact(mut self) -> Self {
        self.boxed = true;
        self.compact = true;
        self
    }

    /// A tinted box without a line, as on the settings pages.
    pub fn filled(mut self) -> Self {
        self.boxed = true;
        self.filled = true;
        self
    }

    /// The small box with sharp corners, as in the onboarding.
    pub fn square(mut self) -> Self {
        self.square = true;
        self.compact()
    }

    /// The box with a stronger line, as in dialogs.
    pub fn outlined(mut self, look: Look) -> Self {
        self.boxed = true;
        self.outlined = Some(look);
        self
    }

    pub fn max_chars(mut self, max: usize) -> Self {
        self.max_chars = max;
        self
    }

    /// Called with the new text after every change by the user.
    pub fn on_change(mut self, listener: impl Fn(&str, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(listener));
        self
    }
}

impl RenderOnce for TextField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = self.focus.clone();
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| FieldState {
            core: TextCore::new(focus.unwrap_or_else(|| cx.focus_handle()), false),
            palette: self.palette,
            placeholder_color: None,
            on_change: None,
        });
        state.update(cx, |state, _| {
            state.palette = self.palette;
            state.placeholder_color = self.placeholder_color;
            state.on_change = self.on_change;
            let core = &mut state.core;
            if let Some(focus) = self.focus {
                core.focus = focus;
            }
            core.multiline = self.multiline;
            core.max_chars = self.max_chars;
            core.placeholder = self.placeholder;
            if core.doc.to_plain_text() != self.value {
                core.doc = RichDocument::from_plain_text(&self.value);
                core.doc.set_cursor(core.doc.len_chars());
                core.marked = None;
            }
        });
        if !self.boxed {
            return state.into_any_element();
        }
        let p = self.palette;
        let focus = state.read(cx).core.focus.clone();
        let focused = focus.is_focused(window);
        div()
            .id(self.id)
            .flex()
            .flex_col()
            .w_full()
            .px_2p5()
            .py_1p5()
            .when(self.multiline, |el| {
                el.min_h(px(if self.filled { 84. } else { 64. }))
            })
            .when(!self.square, |el| el.corner(6.))
            .when(self.square, |el| el.py(px(7.)).line_height(px(15.)))
            .border_1()
            .border_color(rgb(match (focused, self.filled) {
                (true, _) => p.accent,
                (_, true) => p.hover,
                _ => p.border,
            }))
            .bg(rgb(if self.filled { p.hover } else { p.raised }))
            .when_some(self.min_height, |el, height| el.min_h(px(height)))
            .map(|el| match (self.compact, self.multiline) {
                (true, true) => el.fs_sm(),
                (true, false) => el.fs_xs(),
                _ => el.fs_md(),
            })
            .when_some(self.outlined, |el, look| {
                el.py(px(7.))
                    .rounded(look.control())
                    .when(!focused, |el| el.border_color(rgb(p.border_strong)))
                    .bg(rgb(p.content))
                    .fs_sm()
                    .line_tight()
                    .when(self.multiline, |el| el.py(px(8.)).min_h(px(74.)).fs_base())
            })
            .cursor_text()
            // The rest of the box is part of the field.
            .on_click(move |_, window, cx| window.focus(&focus, cx))
            .child(state)
            .into_any_element()
    }
}

struct FieldState {
    core: TextCore,
    palette: &'static Palette,
    placeholder_color: Option<u32>,
    on_change: Option<OnChange>,
}

impl TextHost for FieldState {
    fn text_core(&self) -> &TextCore {
        &self.core
    }

    fn text_core_mut(&mut self) -> &mut TextCore {
        &mut self.core
    }

    fn text_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(listener) = self.on_change.clone() {
            let text = self.core.doc.to_plain_text().to_owned();
            listener(&text, window, cx);
        }
    }

    fn look(&self, font: gpui::Font, size: Pixels, _: bool) -> TextLook {
        let p = self.palette;
        let mut runs = vec![StyledRun {
            range: 0..self.core.doc.to_plain_text().len(),
            font_size: size,
            style: plain_run(font, rgb(p.text).into()),
        }];
        mark_composition(&self.core, &mut runs);
        TextLook {
            runs,
            placeholder: rgb(self.placeholder_color.unwrap_or(p.text3)).into(),
            cursor: rgb(p.accent).into(),
            selection: selection_color(p),
        }
    }
}

/// The background of selected text.
pub(crate) fn selection_color(p: &Palette) -> gpui::Hsla {
    let mut color: gpui::Hsla = rgb(p.accent).into();
    color.a = 0.25;
    color
}

impl gpui::Render for FieldState {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        text_area(self, cx).w_full()
    }
}
