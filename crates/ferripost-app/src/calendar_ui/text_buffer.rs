//! Plain-text editing buffer with UTF-8 safe char cursor, anchor selection,
//! multi-line navigation, clipboard cut/copy/paste, and caret/selection view.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{App, ClipboardItem, Div, KeyDownEvent, div, px, rgb};

use crate::theme::Palette;

#[derive(Debug, Clone)]
pub struct PlainTextBuffer {
    text: String,
    /// Caret position in Unicode scalar values (`char`s).
    cursor: usize,
    /// Selection anchor in Unicode scalar values. When `anchor != cursor`, the
    /// selection spans `min(cursor, anchor)..max(cursor, anchor)`.
    anchor: usize,
    multiline: bool,
    max_chars: usize,
}

impl PlainTextBuffer {
    pub fn new(text: impl Into<String>, multiline: bool, max_chars: usize) -> Self {
        let text = sanitize_input(&text.into(), multiline, max_chars);
        let end = text.chars().count();
        Self {
            text,
            cursor: end,
            anchor: end,
            multiline,
            max_chars,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = sanitize_input(text, self.multiline, self.max_chars);
        let end = self.text.chars().count();
        self.cursor = end;
        self.anchor = end;
    }

    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        if self.cursor == self.anchor {
            None
        } else {
            Some(self.cursor.min(self.anchor)..self.cursor.max(self.anchor))
        }
    }

    pub fn selected_text(&self) -> String {
        let Some(range) = self.selection() else {
            return String::new();
        };
        let start = self.byte_offset(range.start);
        let end = self.byte_offset(range.end);
        self.text[start..end].to_owned()
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.char_len();
    }

    pub fn set_cursor(&mut self, pos: usize, extend: bool) {
        let clamped = pos.min(self.char_len());
        self.cursor = clamped;
        if !extend {
            self.anchor = clamped;
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        let start = self.byte_offset(range.start);
        let end = self.byte_offset(range.end);
        self.text.replace_range(start..end, "");
        self.cursor = range.start;
        self.anchor = range.start;
        true
    }

    pub fn insert(&mut self, raw: &str) -> bool {
        let mut clean = String::new();
        for ch in raw.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' && !self.multiline {
                continue;
            }
            if ch.is_control() && ch != '\n' && ch != '\t' {
                continue;
            }
            clean.push(ch);
        }
        if clean.is_empty() && self.selection().is_none() {
            return false;
        }
        self.delete_selection();
        let current_len = self.char_len();
        let room = self.max_chars.saturating_sub(current_len);
        let insert_str: String = clean.chars().take(room).collect();
        if insert_str.is_empty() {
            return false;
        }
        let added = insert_str.chars().count();
        let byte_idx = self.byte_offset(self.cursor);
        self.text.insert_str(byte_idx, &insert_str);
        self.cursor += added;
        self.anchor = self.cursor;
        true
    }

    pub fn backspace(&mut self, word: bool, to_line_start: bool) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let target = if to_line_start {
            self.line_start_of(self.cursor)
        } else if word {
            self.prev_word_boundary(self.cursor)
        } else {
            self.cursor - 1
        };
        if target == self.cursor {
            return false;
        }
        let start = self.byte_offset(target);
        let end = self.byte_offset(self.cursor);
        self.text.replace_range(start..end, "");
        self.cursor = target;
        self.anchor = target;
        true
    }

    pub fn delete_forward(&mut self, word: bool) -> bool {
        if self.delete_selection() {
            return true;
        }
        let len = self.char_len();
        if self.cursor >= len {
            return false;
        }
        let target = if word {
            self.next_word_boundary(self.cursor)
        } else {
            self.cursor + 1
        };
        let start = self.byte_offset(self.cursor);
        let end = self.byte_offset(target);
        self.text.replace_range(start..end, "");
        true
    }

    pub fn move_horizontal(&mut self, left: bool, word: bool, extend: bool) {
        if !extend
            && !word
            && let Some(sel) = self.selection()
        {
            self.cursor = if left { sel.start } else { sel.end };
            self.anchor = self.cursor;
            return;
        }
        let next = if left {
            if word {
                self.prev_word_boundary(self.cursor)
            } else {
                self.cursor.saturating_sub(1)
            }
        } else if word {
            self.next_word_boundary(self.cursor)
        } else {
            (self.cursor + 1).min(self.char_len())
        };
        self.set_cursor(next, extend);
    }

    pub fn move_line_boundary(&mut self, end: bool, extend: bool) {
        let next = if end {
            self.line_end_of(self.cursor)
        } else {
            self.line_start_of(self.cursor)
        };
        self.set_cursor(next, extend);
    }

    pub fn move_vertical(&mut self, up: bool, extend: bool) {
        if !self.multiline {
            self.set_cursor(if up { 0 } else { self.char_len() }, extend);
            return;
        }
        let lines = self.line_ranges();
        let cur_line = lines
            .iter()
            .position(|r| self.cursor >= r.start && self.cursor <= r.end)
            .unwrap_or(0);
        let col = self.cursor.saturating_sub(lines[cur_line].start);
        if up {
            if cur_line == 0 {
                self.set_cursor(0, extend);
            } else {
                let prev = &lines[cur_line - 1];
                self.set_cursor((prev.start + col).min(prev.end), extend);
            }
        } else if cur_line + 1 >= lines.len() {
            self.set_cursor(self.char_len(), extend);
        } else {
            let next = &lines[cur_line + 1];
            self.set_cursor((next.start + col).min(next.end), extend);
        }
    }

    /// Handles standard macOS text-editing keystrokes. Returns `true` when the
    /// event was consumed (text, cursor, or selection changed).
    pub fn apply_key(&mut self, event: &KeyDownEvent, cx: &mut App) -> bool {
        let m = event.keystroke.modifiers;
        let cmd = m.platform || m.control;
        let key = event.keystroke.key.as_str();

        if cmd && !m.alt {
            match key {
                "a" => {
                    self.select_all();
                    return true;
                }
                "c" => {
                    let sel = self.selected_text();
                    if !sel.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(sel));
                    }
                    return true;
                }
                "x" => {
                    let sel = self.selected_text();
                    if !sel.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(sel));
                        self.delete_selection();
                    }
                    return true;
                }
                "v" => {
                    if let Some(paste) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        return self.insert(&paste);
                    }
                    return false;
                }
                "left" => {
                    self.move_line_boundary(false, m.shift);
                    return true;
                }
                "right" => {
                    self.move_line_boundary(true, m.shift);
                    return true;
                }
                "up" => {
                    self.set_cursor(0, m.shift);
                    return true;
                }
                "down" => {
                    self.set_cursor(self.char_len(), m.shift);
                    return true;
                }
                "backspace" => return self.backspace(false, true),
                _ => return false,
            }
        }

        match key {
            "left" => {
                self.move_horizontal(true, m.alt, m.shift);
                true
            }
            "right" => {
                self.move_horizontal(false, m.alt, m.shift);
                true
            }
            "up" => {
                self.move_vertical(true, m.shift);
                true
            }
            "down" => {
                self.move_vertical(false, m.shift);
                true
            }
            "home" => {
                self.move_line_boundary(false, m.shift);
                true
            }
            "end" => {
                self.move_line_boundary(true, m.shift);
                true
            }
            "backspace" => self.backspace(m.alt, false),
            "delete" => self.delete_forward(m.alt),
            "enter" if self.multiline => self.insert("\n"),
            _ => {
                if let Some(typed) = crate::keyboard::typed_text(event) {
                    self.insert(typed)
                } else {
                    false
                }
            }
        }
    }

    fn byte_offset(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(b, _)| b)
    }

    fn line_ranges(&self) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        let mut start = 0usize;
        for (idx, ch) in self.text.chars().enumerate() {
            if ch == '\n' {
                ranges.push(start..idx);
                start = idx + 1;
            }
        }
        ranges.push(start..self.char_len());
        ranges
    }

    fn line_start_of(&self, pos: usize) -> usize {
        self.line_ranges()
            .into_iter()
            .find(|r| pos >= r.start && pos <= r.end)
            .map_or(0, |r| r.start)
    }

    fn line_end_of(&self, pos: usize) -> usize {
        self.line_ranges()
            .into_iter()
            .find(|r| pos >= r.start && pos <= r.end)
            .map_or(self.char_len(), |r| r.end)
    }

    fn prev_word_boundary(&self, pos: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = pos.min(chars.len());
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    fn next_word_boundary(&self, pos: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = pos.min(chars.len());
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        i
    }

    /// Renders a multi-line or single-line text area showing the caret and
    /// active selection range when focused.
    pub fn render_box(&self, placeholder: &str, focused: bool, p: &Palette) -> Div {
        let base = div()
            .w_full()
            .px_2()
            .py_1p5()
            .rounded_md()
            .border_1()
            .border_color(rgb(if focused { p.accent } else { p.border }))
            .bg(rgb(p.raised))
            .text_sm()
            .when(self.multiline, |el| el.min_h(px(64.)));

        if self.text.is_empty() && !focused {
            return base.text_color(rgb(p.text3)).child(placeholder.to_owned());
        }

        let sel = self.selection();
        let lines = self.line_ranges();
        let chars: Vec<char> = self.text.chars().collect();

        let rendered_lines: Vec<Div> = lines
            .into_iter()
            .map(|r| {
                let mut row = div().flex().flex_wrap().items_center().min_h(px(18.));
                let line_sel = sel.as_ref().and_then(|s| {
                    let lo = s.start.max(r.start);
                    let hi = s.end.min(r.end);
                    (lo < hi).then_some(lo..hi)
                });
                if let Some(ls) = line_sel {
                    let before: String = chars[r.start..ls.start].iter().collect();
                    let mid: String = chars[ls.start..ls.end].iter().collect();
                    let after: String = chars[ls.end..r.end].iter().collect();
                    if !before.is_empty() {
                        row = row.child(div().text_color(rgb(p.text)).child(before));
                    }
                    row = row.child(
                        div()
                            .debug_selector(|| "text-buffer-selection".into())
                            .bg(rgb(p.accent_subtle))
                            .text_color(rgb(p.text))
                            .child(mid),
                    );
                    if !after.is_empty() {
                        row = row.child(div().text_color(rgb(p.text)).child(after));
                    }
                } else if focused && self.cursor >= r.start && self.cursor <= r.end {
                    let before: String = chars[r.start..self.cursor].iter().collect();
                    let after: String = chars[self.cursor..r.end].iter().collect();
                    let empty_before = before.is_empty();
                    if !empty_before {
                        row = row.child(div().text_color(rgb(p.text)).child(before));
                    }
                    row = row.child(
                        div()
                            .debug_selector(|| "text-buffer-caret".into())
                            .w(px(1.5))
                            .h(px(15.))
                            .bg(rgb(p.accent)),
                    );
                    if !after.is_empty() {
                        row = row.child(div().text_color(rgb(p.text)).child(after));
                    } else if empty_before && self.text.is_empty() {
                        row =
                            row.child(div().text_color(rgb(p.text3)).child(placeholder.to_owned()));
                    }
                } else {
                    let text: String = chars[r.start..r.end].iter().collect();
                    row = row.child(div().text_color(rgb(p.text)).child(text));
                }
                row
            })
            .collect();

        base.flex().flex_col().children(rendered_lines)
    }
}

fn sanitize_input(raw: &str, multiline: bool, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| {
            c != '\r' && (multiline || c != '\n') && (!c.is_control() || c == '\n' || c == '\t')
        })
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_insert_selection_and_multiline_navigation() {
        let mut buf = PlainTextBuffer::new("hello\nworld", true, 500);
        assert_eq!(buf.cursor(), 11);
        buf.move_horizontal(true, false, true);
        buf.move_horizontal(true, false, true);
        assert_eq!(buf.selected_text(), "ld");
        buf.insert("k");
        assert_eq!(buf.text(), "hello\nwork");
        assert_eq!(buf.selection(), None);

        buf.move_vertical(true, false);
        assert_eq!(buf.cursor(), 4);
        buf.move_line_boundary(false, true);
        assert_eq!(buf.selected_text(), "hell");
        buf.backspace(false, false);
        assert_eq!(buf.text(), "o\nwork");

        buf.select_all();
        assert_eq!(buf.selected_text(), "o\nwork");
        buf.insert("line1\r\nline2");
        assert_eq!(buf.text(), "line1\nline2");
    }
}
