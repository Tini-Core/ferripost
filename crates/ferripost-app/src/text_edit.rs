//! Text that can be edited: cursor, selection by keyboard and mouse,
//! clipboard, undo, and input methods for accents and other scripts.
//!
//! [`TextField`] is the plain input for forms. The mail editor hosts the same
//! machinery through [`TextHost`] and adds formats and spelling marks.

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, Entity, FocusHandle,
    GlobalElementId, Hsla, InputHandler, InspectorElementId, KeyDownEvent, Keystroke, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, SharedString, Style, TextRun,
    UTF16Selection, Window, div, fill, point, prelude::*, px, relative,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::composer::RichDocument;
use crate::keyboard::{CopyText, CutText, PasteText, SelectAllText};

mod field;
mod layout;
#[cfg(test)]
mod tests;

pub use field::TextField;
pub(crate) use field::selection_color;
pub use layout::{StyledRun, TextLayout, plain_run};

const BLINK: Duration = Duration::from_millis(530);

/// The text field that had the keyboard last.
///
/// This is no key context on purpose: a context would sit below those of the
/// views around the field, and the shortcuts of the whole app, which have no
/// context, would then win over the shortcuts of these views.
struct TypingIn(FocusHandle);

impl gpui::Global for TypingIn {}

/// Whether the user is typing in a text field. Shortcuts of single letters
/// have to check this.
pub fn is_typing(window: &Window, cx: &App) -> bool {
    cx.try_global::<TypingIn>()
        .is_some_and(|field| field.0.is_focused(window))
}

/// The state of one text field.
pub struct TextCore {
    pub doc: RichDocument,
    pub focus: FocusHandle,
    pub multiline: bool,
    pub placeholder: SharedString,
    /// Someone else is writing here, so input waits.
    pub locked: bool,
    pub max_chars: usize,
    /// What an input method is still composing, as characters of the text.
    marked: Option<Range<usize>>,
    layout: Option<Rc<TextLayout>>,
    bounds: Bounds<Pixels>,
    /// How far a single line is scrolled to the left.
    scrolled: Pixels,
    /// Where up and down want to go on lines that are shorter.
    column: Option<Pixels>,
    selecting: bool,
    cursor_on: bool,
    blink: Option<gpui::Task<()>>,
}

impl TextCore {
    pub fn new(focus: FocusHandle, multiline: bool) -> Self {
        Self {
            doc: RichDocument::new(),
            focus,
            multiline,
            placeholder: SharedString::default(),
            locked: false,
            max_chars: usize::MAX,
            marked: None,
            layout: None,
            bounds: Bounds::default(),
            scrolled: px(0.),
            column: None,
            selecting: false,
            cursor_on: true,
            blink: None,
        }
    }

    fn text(&self) -> &str {
        self.doc.to_plain_text()
    }

    fn byte(&self, char: usize) -> usize {
        byte_of(self.text(), char)
    }

    fn char(&self, byte: usize) -> usize {
        self.text()[..byte].chars().count()
    }

    /// Turns a range of characters into bytes.
    pub fn bytes(&self, range: &Range<usize>) -> Range<usize> {
        self.byte(range.start)..self.byte(range.end)
    }

    fn selected(&self) -> Range<usize> {
        let cursor = self.doc.cursor();
        self.doc.selection().unwrap_or(cursor..cursor)
    }

    fn move_to(&mut self, char: usize, extend: bool) {
        self.column = None;
        if extend {
            self.doc.extend_to(char);
        } else {
            self.doc.set_cursor(char);
        }
    }

    /// Replaces characters. Returns whether the text changed.
    fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
        if !self.multiline {
            // Enter and Tab belong to the form.
            if matches!(text.as_str(), "\n" | "\t") {
                return false;
            }
            text = text.replace('\n', " ");
        }
        text.retain(|c| c == '\n' || c == '\t' || !c.is_control());
        let room = self
            .max_chars
            .saturating_sub(self.doc.len_chars() - range.len());
        let text: String = text.chars().take(room).collect();
        if self.locked || (text.is_empty() && range.is_empty()) {
            return false;
        }
        self.column = None;
        if range != self.selected() {
            if range.is_empty() {
                self.doc.set_cursor(range.start);
            } else {
                self.doc.select(range);
            }
        }
        self.doc.insert_text(&text);
        true
    }

    fn insert(&mut self, text: &str) -> bool {
        self.replace(self.selected(), text)
    }

    /// The character before or after a position, whole words, or the edge of
    /// the line.
    fn step(&self, from: usize, forward: bool, reach: Reach) -> usize {
        let text = self.text();
        let byte = self.byte(from);
        let target = match (reach, forward) {
            (Reach::Character, true) => {
                byte + text[byte..].graphemes(true).next().map_or(0, str::len)
            }
            (Reach::Character, false) => {
                byte - text[..byte].graphemes(true).next_back().map_or(0, str::len)
            }
            (Reach::Word, true) => text[byte..]
                .unicode_word_indices()
                .next()
                .map_or(text.len(), |(at, word)| byte + at + word.len()),
            (Reach::Word, false) => text[..byte]
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(at, _)| at),
            (Reach::Line, _) => {
                let line = match &self.layout {
                    Some(layout) => layout.line(byte),
                    None => 0..text.len(),
                };
                if forward { line.end } else { line.start }
            }
            (Reach::Paragraph, true) => text[byte..].find('\n').map_or(text.len(), |at| byte + at),
            (Reach::Paragraph, false) => text[..byte].rfind('\n').map_or(0, |at| at + 1),
            (Reach::Everything, true) => text.len(),
            (Reach::Everything, false) => 0,
        };
        self.char(target.min(text.len()))
    }

    fn delete(&mut self, forward: bool, reach: Reach) -> bool {
        let mut range = self.selected();
        if range.is_empty() {
            let target = self.step(range.start, forward, reach);
            range = range.start.min(target)..range.end.max(target);
        }
        // At the start of a line ⌘⌫ takes the line break.
        if range.is_empty() && reach == Reach::Line {
            let target = self.step(range.start, forward, Reach::Character);
            range = range.start.min(target)..range.end.max(target);
        }
        self.replace(range, "")
    }

    fn move_vertical(&mut self, down: bool, extend: bool) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let cursor = self.byte(self.doc.cursor());
        let x = self
            .column
            .unwrap_or_else(|| layout.cursor(cursor).origin.x);
        let target = match layout.vertical(cursor, down, x) {
            Some(target) => self.char(target),
            None if down => self.doc.len_chars(),
            None => 0,
        };
        self.move_to(target, extend);
        self.column = Some(x);
    }

    /// The character next to a point in the window.
    pub fn char_at(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = &self.layout else {
            return 0;
        };
        let local = position - self.bounds.origin + point(self.scrolled, px(0.));
        self.char(layout.offset_at(local).min(self.text().len()))
    }

    /// The boxes of a range of characters in the window.
    pub fn boxes(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let Some(layout) = &self.layout else {
            return Vec::new();
        };
        let origin = self.bounds.origin - point(self.scrolled, px(0.));
        let boxes = layout.boxes(&(self.byte(range.start)..self.byte(range.end)));
        boxes.into_iter().map(|area| area + origin).collect()
    }

    /// Where the cursor is in the window.
    pub fn cursor_bounds(&self) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let origin = self.bounds.origin - point(self.scrolled, px(0.));
        Some(layout.cursor(self.byte(self.doc.cursor())) + origin)
    }

    fn utf16_of(&self, char: usize) -> usize {
        self.text().chars().take(char).map(char::len_utf16).sum()
    }

    fn char_of_utf16(&self, offset: usize) -> usize {
        let mut seen = 0;
        self.text()
            .chars()
            .take_while(|c| {
                seen += c.len_utf16();
                seen <= offset
            })
            .count()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_of(range.start)..self.utf16_of(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.char_of_utf16(range.start)..self.char_of_utf16(range.end)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Reach {
    Character,
    Word,
    Line,
    Paragraph,
    Everything,
}

fn byte_of(text: &str, char: usize) -> usize {
    text.char_indices()
        .nth(char)
        .map_or(text.len(), |(byte, _)| byte)
}

/// How a field looks. The font comes from the element around it.
pub struct TextLook {
    pub runs: Vec<StyledRun>,
    pub placeholder: Hsla,
    pub cursor: Hsla,
    pub selection: Hsla,
}

/// A view that shows an editable text.
pub trait TextHost: 'static + Sized {
    fn text_core(&self) -> &TextCore;
    fn text_core_mut(&mut self) -> &mut TextCore;
    /// The user changed the text.
    fn text_changed(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// `font` and `size` are those of the element around the text.
    fn look(&self, font: gpui::Font, size: Pixels, focused: bool) -> TextLook;
}

/// The element for the text of a host, with all input connected.
pub fn text_area<V: TextHost>(host: &V, cx: &mut Context<V>) -> gpui::Div {
    let core = host.text_core();
    div()
        .flex()
        .flex_col()
        .track_focus(&core.focus)
        .cursor(CursorStyle::IBeam)
        .on_mouse_down(MouseButton::Left, cx.listener(mouse_down))
        .on_mouse_move(cx.listener(mouse_move))
        .on_mouse_up(MouseButton::Left, cx.listener(mouse_up))
        .on_mouse_up_out(MouseButton::Left, cx.listener(mouse_up))
        .on_key_down(cx.listener(|host: &mut V, event, window, cx| {
            if key_down(host, event, window, cx) {
                cx.stop_propagation();
            }
        }))
        .on_action(cx.listener(|host: &mut V, _: &CutText, window, cx| {
            press(host, "cmd-x", window, cx);
        }))
        .on_action(cx.listener(|host: &mut V, _: &CopyText, window, cx| {
            press(host, "cmd-c", window, cx);
        }))
        .on_action(cx.listener(|host: &mut V, _: &PasteText, window, cx| {
            press(host, "cmd-v", window, cx);
        }))
        .on_action(cx.listener(|host: &mut V, _: &SelectAllText, window, cx| {
            press(host, "cmd-a", window, cx);
        }))
        .child(TextElement { host: cx.entity() })
}

fn mouse_down<V: TextHost>(
    host: &mut V,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let core = host.text_core_mut();
    window.focus(&core.focus);
    let at = core.char_at(event.position);
    match event.click_count {
        1 => {
            core.move_to(at, event.modifiers.shift);
            core.selecting = true;
        }
        2 => {
            let byte = core.byte(at);
            let words = core.text().split_word_bound_indices();
            let word = words
                .map(|(start, word)| start..start + word.len())
                .find(|range| range.contains(&byte))
                .unwrap_or(byte..byte);
            let range = core.char(word.start)..core.char(word.end);
            core.doc.select(range);
        }
        _ => {
            let start = core.step(at, false, Reach::Paragraph);
            let end = core.step(at, true, Reach::Paragraph);
            core.doc.select(start..end);
        }
    }
    cx.stop_propagation();
    show_cursor(host, cx);
}

fn mouse_move<V: TextHost>(
    host: &mut V,
    event: &MouseMoveEvent,
    _: &mut Window,
    cx: &mut Context<V>,
) {
    let core = host.text_core_mut();
    if core.selecting && event.dragging() {
        let at = core.char_at(event.position);
        if at != core.doc.cursor() {
            core.move_to(at, true);
            show_cursor(host, cx);
        }
    }
}

fn mouse_up<V: TextHost>(host: &mut V, _: &gpui::MouseUpEvent, _: &mut Window, _: &mut Context<V>) {
    host.text_core_mut().selecting = false;
}

/// Does what a key does, for the entries of the Edit menu.
fn press<V: TextHost>(host: &mut V, key: &str, window: &mut Window, cx: &mut Context<V>) {
    if let Ok(keystroke) = Keystroke::parse(key) {
        let event = KeyDownEvent {
            keystroke,
            is_held: false,
        };
        key_down(host, &event, window, cx);
    }
}

/// Handles keys that move, delete, or use the clipboard. Typed characters
/// arrive through the input method instead.
pub fn key_down<V: TextHost>(
    host: &mut V,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<V>,
) -> bool {
    let core = host.text_core_mut();
    let key = &event.keystroke;
    let modifiers = key.modifiers;
    let extend = modifiers.shift;
    let reach = if modifiers.platform {
        Reach::Line
    } else if modifiers.alt {
        Reach::Word
    } else {
        Reach::Character
    };
    let cursor = core.doc.cursor();
    let mut changed = false;
    match key.key.as_str() {
        side @ ("left" | "right") => {
            let forward = side == "right";
            let selected = core.selected();
            let target = if !extend && !selected.is_empty() && reach == Reach::Character {
                if forward {
                    selected.end
                } else {
                    selected.start
                }
            } else {
                core.step(cursor, forward, reach)
            };
            core.move_to(target, extend);
        }
        side @ ("up" | "down") if core.multiline => {
            let down = side == "down";
            match reach {
                Reach::Line => core.move_to(core.step(cursor, down, Reach::Everything), extend),
                Reach::Word => core.move_to(core.step(cursor, down, Reach::Paragraph), extend),
                _ => core.move_vertical(down, extend),
            }
        }
        side @ ("home" | "end") => {
            let target = core.step(cursor, side == "end", Reach::Line);
            core.move_to(target, extend);
        }
        // In an empty field the view around it may use them.
        "backspace" | "delete" if core.text().is_empty() => return false,
        "backspace" => changed = core.delete(false, reach),
        "delete" => changed = core.delete(true, reach),
        "enter" if core.multiline && !modifiers.platform => changed = core.insert("\n"),
        "a" if modifiers.platform => core.doc.select_all(),
        "c" if modifiers.platform => copy(core, cx),
        "x" if modifiers.platform => {
            copy(core, cx);
            changed = core.doc.selection().is_some() && core.insert("");
        }
        "v" if modifiers.platform => {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                changed = core.insert(&text);
            }
        }
        "z" if modifiers.platform && !core.locked => {
            changed = if extend {
                core.doc.redo()
            } else {
                core.doc.undo()
            };
        }
        // The keys every macOS text field knows.
        "a" | "e" if modifiers.control => {
            let target = core.step(cursor, key.key == "e", Reach::Paragraph);
            core.move_to(target, extend);
        }
        "k" if modifiers.control => changed = core.delete(true, Reach::Paragraph),
        "h" if modifiers.control => changed = core.delete(false, Reach::Character),
        "d" if modifiers.control => changed = core.delete(true, Reach::Character),
        _ => return false,
    }
    if changed {
        host.text_changed(window, cx);
    }
    show_cursor(host, cx);
    true
}

fn copy(core: &TextCore, cx: &mut App) {
    let text = core.doc.selected_text();
    if !text.is_empty() {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}

/// Shows the cursor at once and starts to blink anew.
fn show_cursor<V: TextHost>(host: &mut V, cx: &mut Context<V>) {
    let core = host.text_core_mut();
    core.cursor_on = true;
    core.blink = Some(cx.spawn(async move |host, cx| {
        loop {
            cx.background_executor().timer(BLINK).await;
            let alive = host.update(cx, |host, cx| {
                let core = host.text_core_mut();
                core.cursor_on = !core.cursor_on;
                cx.notify();
            });
            if alive.is_err() {
                return;
            }
        }
    }));
    cx.notify();
}

struct TextElement<V> {
    host: Entity<V>,
}

struct Prepared {
    layout: Rc<TextLayout>,
    placeholder: Option<Rc<TextLayout>>,
    look: TextLook,
    selection: Vec<Bounds<Pixels>>,
}

impl<V: TextHost> TextElement<V> {
    fn layout(&self, width: Option<Pixels>, window: &Window, cx: &App) -> (TextLayout, TextLook) {
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let focused = self.host.read(cx).text_core().focus.is_focused(window);
        let look = self.host.read(cx).look(style.font(), size, focused);
        let core = self.host.read(cx).text_core();
        let width = width.filter(|_| core.multiline);
        let base = (size, window.line_height());
        (
            TextLayout::new(core.text(), &look.runs, base, width, window),
            look,
        )
    }
}

impl<V: TextHost> IntoElement for TextElement<V> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<V: TextHost> Element for TextElement<V> {
    type RequestLayoutState = ();
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if !self.host.read(cx).text_core().multiline {
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        }
        let this = Self {
            host: self.host.clone(),
        };
        let text_style = window.text_style();
        let id = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let measure = |window: &mut Window| this.layout(width, window, cx).0.size();
            // Measuring happens outside of the element, so without its font.
            let refinement = gpui::TextStyleRefinement {
                font_family: Some(text_style.font_family.clone()),
                font_size: Some(text_style.font_size),
                font_weight: Some(text_style.font_weight),
                line_height: Some(text_style.line_height),
                ..Default::default()
            };
            let mut size = window.with_text_style(Some(refinement), measure);
            size.width = width.unwrap_or(size.width);
            size
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepared {
        let (layout, look) = self.layout(Some(bounds.size.width), window, cx);
        let layout = Rc::new(layout);
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        self.host.update(cx, |host, _| {
            let core = host.text_core_mut();
            let placeholder = core.text().is_empty().then(|| {
                let text = core.placeholder.clone();
                let runs = [StyledRun {
                    range: 0..text.len(),
                    font_size: size,
                    style: plain_run(style.font(), look.placeholder),
                }];
                Rc::new(TextLayout::new(
                    &text,
                    &runs,
                    (size, line_height),
                    core.multiline.then_some(bounds.size.width),
                    window,
                ))
            });
            // A long single line follows the cursor.
            if !core.multiline {
                let x = layout.cursor(core.byte(core.doc.cursor())).right();
                let most = (layout.size().width + px(2.) - bounds.size.width).max(px(0.));
                let least = (x - bounds.size.width).max(px(0.));
                core.scrolled = core.scrolled.clamp(least, x.max(least)).min(most);
            }
            core.layout = Some(layout.clone());
            core.bounds = bounds;
            let selected = core
                .doc
                .selection()
                .filter(|_| core.focus.is_focused(window));
            Prepared {
                selection: selected.map_or_else(Vec::new, |range| core.boxes(&range)),
                layout,
                placeholder,
                look,
            }
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.host.read(cx).text_core().focus.clone();
        if focus.is_focused(window) {
            cx.set_global(TypingIn(focus.clone()));
        }
        let core = self.host.read(cx).text_core();
        let focused = focus.is_focused(window) && window.is_window_active();
        let origin = bounds.origin - point(core.scrolled, px(0.));
        let blinking = core.blink.is_some();
        let cursor = (focused && (core.cursor_on || !blinking) && core.doc.selection().is_none())
            .then(|| core.cursor_bounds())
            .flatten();
        window.handle_input(&focus, HostInput(self.host.clone()), cx);
        let clip = gpui::ContentMask {
            // The cursor may stand at the very edge.
            bounds: Bounds::new(
                bounds.origin - point(px(1.), px(0.)),
                bounds.size + gpui::size(px(3.), px(0.)),
            ),
        };
        window.with_content_mask(Some(clip), |window| {
            let text = prepared.placeholder.as_ref().unwrap_or(&prepared.layout);
            text.paint_background(origin, window, cx);
            for area in &prepared.selection {
                window.paint_quad(fill(*area, prepared.look.selection));
            }
            text.paint(origin, window, cx);
            if let Some(mut cursor) = cursor {
                let gap = cursor.size.height * 0.12;
                cursor.origin.y += gap;
                cursor.size.height -= gap * 2.;
                window.paint_quad(fill(cursor, prepared.look.cursor));
            }
        });
        // The cursor blinks only where it is.
        let host = self.host.clone();
        if focused != blinking {
            cx.defer(move |cx| {
                host.update(cx, |host, cx| {
                    if focused {
                        show_cursor(host, cx);
                    } else {
                        host.text_core_mut().blink = None;
                    }
                });
            });
        }
    }
}

/// Connects a host to the input method of the system.
struct HostInput<V>(Entity<V>);

impl<V: TextHost> HostInput<V> {
    fn edit(&self, window: &mut Window, cx: &mut App, edit: impl FnOnce(&mut TextCore) -> bool) {
        self.0.update(cx, |host, cx| {
            if edit(host.text_core_mut()) {
                host.text_changed(window, cx);
            }
            show_cursor(host, cx);
        });
    }
}

impl<V: TextHost> InputHandler for HostInput<V> {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        let core = self.0.read(cx).text_core();
        let range = core.selected();
        Some(UTF16Selection {
            reversed: !range.is_empty() && core.doc.cursor() == range.start,
            range: core.range_to_utf16(&range),
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let core = self.0.read(cx).text_core();
        core.marked.as_ref().map(|range| core.range_to_utf16(range))
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let core = self.0.read(cx).text_core();
        let range = core.range_from_utf16(&range);
        *adjusted = Some(core.range_to_utf16(&range));
        Some(core.text()[core.byte(range.start)..core.byte(range.end)].to_owned())
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.edit(window, cx, |core| {
            let range = range.map(|range| core.range_from_utf16(&range));
            let marked = core.marked.take();
            let range = range.or(marked).unwrap_or_else(|| core.selected());
            core.replace(range, text)
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.edit(window, cx, |core| {
            let range = range.map(|range| core.range_from_utf16(&range));
            let marked = core.marked.take();
            let range = range.or(marked).unwrap_or_else(|| core.selected());
            let start = range.start;
            let changed = core.replace(range, text);
            let end = core.doc.cursor();
            if changed && end > start {
                core.marked = Some(start..end);
                if let Some(selected) = selected {
                    let before = core.utf16_of(start);
                    let from = core.char_of_utf16(before + selected.start);
                    let to = core.char_of_utf16(before + selected.end);
                    core.move_to(from, false);
                    core.move_to(to, true);
                }
            }
            changed
        });
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.0
            .update(cx, |host, _| host.text_core_mut().marked = None);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let core = self.0.read(cx).text_core();
        let range = core.range_from_utf16(&range);
        match core.boxes(&range).first() {
            Some(area) => Some(*area),
            None => core.cursor_bounds(),
        }
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let core = self.0.read(cx).text_core();
        Some(core.utf16_of(core.char_at(position)))
    }
}

/// Underlines what an input method is composing.
pub fn mark_composition(core: &TextCore, runs: &mut Vec<StyledRun>) {
    let Some(marked) = &core.marked else {
        return;
    };
    let marked = core.byte(marked.start)..core.byte(marked.end);
    split_runs(runs, &marked, |style| {
        style.underline = Some(gpui::UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        });
    });
}

/// Changes the style of a range, splitting the runs at its edges.
pub fn split_runs(runs: &mut Vec<StyledRun>, range: &Range<usize>, change: impl Fn(&mut TextRun)) {
    let mut result = Vec::with_capacity(runs.len() + 2);
    for run in runs.drain(..) {
        let from = range.start.clamp(run.range.start, run.range.end);
        let to = range.end.clamp(run.range.start, run.range.end);
        for (part, inside) in [
            (run.range.start..from, false),
            (from..to, true),
            (to..run.range.end, false),
        ] {
            if part.is_empty() {
                continue;
            }
            let mut style = run.style.clone();
            if inside {
                change(&mut style);
            }
            result.push(StyledRun {
                range: part,
                font_size: run.font_size,
                style,
            });
        }
    }
    *runs = result;
}
