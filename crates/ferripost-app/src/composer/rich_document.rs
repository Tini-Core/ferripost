//! Attributed rich-text document model for the composer

//!
//! The document is a plain-text buffer plus non-overlapping format spans over
//! char offsets, a cursor/selection and undo/redo snapshots. HTML
//! serialization lives in [`super::rich_html`] (the minimal safe subset with
//! escaping and link scheme enforcement).

use std::ops::Range;

use super::rich_html::safe_href;

/// Font size steps of the formatting bar (HTML font sizes 2/3/4).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FontSizeStep {
    Small,
    #[default]
    Normal,
    Large,
}

impl FontSizeStep {
    /// CSS keyword emitted in a `<span style="font-size:…">`; `None` for the
    /// default size, which needs no span.
    pub fn css_keyword(self) -> Option<&'static str> {
        match self {
            Self::Small => Some("small"),
            Self::Normal => None,
            Self::Large => Some("large"),
        }
    }
}

/// Formatting applied to a range of text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Format {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub size: FontSizeStep,
    pub link: Option<String>,
}

impl Format {
    fn is_default(&self) -> bool {
        self == &Format::default()
    }
}

/// One contiguous run of equally formatted text (the public run shape).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub size: FontSizeStep,
    pub link: Option<String>,
}

impl TextRun {
    pub fn format(&self) -> Format {
        Format {
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            size: self.size,
            link: self.link.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Span {
    start: usize,
    end: usize,
    format: Format,
}

#[derive(Clone, Debug)]
struct Snapshot {
    text: String,
    spans: Vec<Span>,
    cursor: usize,
    selection: Option<Range<usize>>,
    typing: Format,
}

/// The rich-text document: text + format spans + cursor/selection + undo/redo.
/// All offsets are **char** offsets, never byte offsets.
#[derive(Clone, Debug, Default)]
pub struct RichDocument {
    text: String,
    spans: Vec<Span>,
    cursor: usize,
    selection: Option<Range<usize>>,
    /// Format applied to newly inserted text at a collapsed cursor.
    typing: Format,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Where the last typed character ended. Typing on from here belongs to
    /// the same undo step.
    typed_until: Option<usize>,
}

/// Undo steps that are kept.
const MAX_UNDO: usize = 200;

/// Byte index of the char at `char_idx` (== text.len() when past the end).
fn byte_index(text: &str, char_idx: usize) -> usize {
    match text.char_indices().nth(char_idx) {
        Some((byte, _)) => byte,
        None => text.len(),
    }
}

impl RichDocument {
    pub fn new() -> Self {
        Self::default()
    }

    /// A document from plain text; `\n` becomes a paragraph break.
    pub fn from_plain_text(text: &str) -> Self {
        let mut doc = Self::new();
        doc.text = text.to_owned();
        doc.cursor = doc.len_chars();
        doc
    }

    /// Adds text at the end, for loading a saved document.
    pub(super) fn append(&mut self, text: &str, format: &Format) {
        let start = self.len_chars();
        self.text.push_str(text);
        self.cursor = self.len_chars();
        if !format.is_default() && self.cursor > start {
            self.spans.push(Span {
                start,
                end: self.cursor,
                format: format.clone(),
            });
            self.merge_spans();
        }
    }

    pub fn to_plain_text(&self) -> &str {
        &self.text
    }

    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        self.selection.clone()
    }

    pub fn set_cursor(&mut self, pos: usize) {
        let len = self.len_chars();
        self.cursor = pos.min(len);
        self.selection = None;
        self.typing = self.format_at(self.cursor);
    }

    pub fn select(&mut self, range: Range<usize>) {
        let len = self.len_chars();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        self.selection = (start < end).then_some(start..end);
        self.cursor = end;
        self.typing = self.format_at(start);
    }

    /// Moves the cursor by `delta` char positions. With `extend` (Shift) the
    /// selection grows/shrinks from a fixed anchor; otherwise any selection
    /// collapses to the new cursor. Cursor movement is not an undo step.
    pub fn move_cursor(&mut self, delta: isize, extend: bool) {
        let len = self.len_chars() as isize;
        let target = (self.cursor as isize + delta).clamp(0, len) as usize;
        if extend {
            self.extend_to(target);
        } else {
            self.set_cursor(target);
        }
    }

    /// Moves the cursor to the start (`to_end` = false) or end (true) of the
    /// current line, extending the selection when `extend` is set.
    pub fn move_line_boundary(&mut self, to_end: bool, extend: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let len = chars.len();
        let cursor = self.cursor.min(len);
        let target = if to_end {
            (cursor..len).find(|&i| chars[i] == '\n').unwrap_or(len)
        } else {
            (0..cursor)
                .rev()
                .find(|&i| chars[i] == '\n')
                .map_or(0, |i| i + 1)
        };
        if extend {
            self.extend_to(target);
        } else {
            self.set_cursor(target);
        }
    }

    /// Moves the cursor one line up/down, preserving the column where the
    /// target line is long enough, extending the selection when `extend`.
    pub fn move_line_vertical(&mut self, up: bool, extend: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let len = chars.len();
        let cursor = self.cursor.min(len);
        let line_start = (0..cursor)
            .rev()
            .find(|&i| chars[i] == '\n')
            .map_or(0, |i| i + 1);
        let column = cursor - line_start;
        let target = if up {
            if line_start == 0 {
                0
            } else {
                let prev_end = line_start - 1;
                let prev_start = (0..prev_end)
                    .rev()
                    .find(|&i| chars[i] == '\n')
                    .map_or(0, |i| i + 1);
                (prev_start + column).min(prev_end)
            }
        } else {
            let line_end = (cursor..len).find(|&i| chars[i] == '\n').unwrap_or(len);
            if line_end == len {
                len
            } else {
                let next_start = line_end + 1;
                let next_end = (next_start..len).find(|&i| chars[i] == '\n').unwrap_or(len);
                (next_start + column).min(next_end)
            }
        };
        if extend {
            self.extend_to(target);
        } else {
            self.set_cursor(target);
        }
    }

    /// Selects the whole document.
    pub fn select_all(&mut self) {
        let len = self.len_chars();
        self.cursor = len;
        self.selection = (len > 0).then_some(0..len);
        self.typing = self.format_at(0);
    }

    /// The selected text, or empty when the cursor is collapsed.
    pub fn selected_text(&self) -> String {
        match &self.selection {
            Some(range) => self
                .text
                .chars()
                .skip(range.start)
                .take(range.end - range.start)
                .collect(),
            None => String::new(),
        }
    }

    /// Extends or starts a selection so the cursor lands on `target`, keeping
    /// the opposite end as the anchor (Shift+Arrow semantics).
    pub(crate) fn extend_to(&mut self, target: usize) {
        let len = self.len_chars();
        let target = target.min(len);
        let anchor = match &self.selection {
            Some(range) if self.cursor == range.end => range.start,
            Some(range) => range.end,
            None => self.cursor,
        };
        let (start, end) = if target >= anchor {
            (anchor, target)
        } else {
            (target, anchor)
        };
        self.cursor = target;
        self.selection = (start < end).then_some(start..end);
        self.typing = self.format_at(start);
    }

    /// The format covering char `pos` (at the very end: the last char's).
    pub fn format_at(&self, pos: usize) -> Format {
        let len = self.len_chars();
        if len == 0 {
            return Format::default();
        }
        let pos = pos.min(len - 1);
        self.spans
            .iter()
            .find(|s| s.start <= pos && pos < s.end)
            .map(|s| s.format.clone())
            .unwrap_or_default()
    }

    /// The effective format for the current selection (or typing format when
    /// the cursor is collapsed).
    pub fn current_format(&self) -> Format {
        match &self.selection {
            Some(range) => self.format_at(range.start),
            None => self.typing.clone(),
        }
    }

    /// Materializes contiguous equally formatted runs over the whole text.
    pub fn runs(&self) -> Vec<TextRun> {
        let len = self.len_chars();
        if len == 0 {
            return Vec::new();
        }
        let mut points: Vec<usize> = vec![0, len];
        for span in &self.spans {
            points.push(span.start);
            points.push(span.end);
        }
        points.sort_unstable();
        points.dedup();
        let mut runs: Vec<TextRun> = Vec::new();
        for window in points.windows(2) {
            let (start, end) = (window[0], window[1]);
            if start == end {
                continue;
            }
            let format = self.format_at(start);
            let text: String = self.text.chars().skip(start).take(end - start).collect();
            if let Some(last) = runs.last_mut()
                && last.format() == format
            {
                last.text.push_str(&text);
                continue;
            }
            runs.push(TextRun {
                text,
                bold: format.bold,
                italic: format.italic,
                underline: format.underline,
                size: format.size,
                link: format.link,
            });
        }
        runs
    }

    fn push_undo(&mut self) {
        self.typed_until = None;
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(Snapshot {
            text: self.text.clone(),
            spans: self.spans.clone(),
            cursor: self.cursor,
            selection: self.selection.clone(),
            typing: self.typing.clone(),
        });
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.typed_until = None;
        self.redo.push(Snapshot {
            text: self.text.clone(),
            spans: self.spans.clone(),
            cursor: self.cursor,
            selection: self.selection.clone(),
            typing: self.typing.clone(),
        });
        self.text = snapshot.text;
        self.spans = snapshot.spans;
        self.cursor = snapshot.cursor;
        self.selection = snapshot.selection;
        self.typing = snapshot.typing;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push(Snapshot {
            text: self.text.clone(),
            spans: self.spans.clone(),
            cursor: self.cursor,
            selection: self.selection.clone(),
            typing: self.typing.clone(),
        });
        self.text = snapshot.text;
        self.spans = snapshot.spans;
        self.cursor = snapshot.cursor;
        self.selection = snapshot.selection;
        self.typing = snapshot.typing;
        true
    }

    /// Inserts text at the cursor, replacing the selection when one exists.
    /// The inserted text carries the typing format (or the selection's format).
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() && self.selection.is_none() {
            return;
        }
        // One undo step takes back a whole word, not single characters.
        let is_typing = self.selection.is_none()
            && self.typed_until == Some(self.cursor)
            && text.chars().count() == 1
            && !text.starts_with(char::is_whitespace);
        if !is_typing {
            self.push_undo();
        }
        let len = self.len_chars();
        let (start, end) = match &self.selection {
            Some(range) => (range.start.min(len), range.end.min(len)),
            None => (self.cursor.min(len), self.cursor.min(len)),
        };
        let end = end.max(start);
        let format = if start == end {
            self.typing.clone()
        } else {
            self.format_at(start)
        };
        let byte_start = byte_index(&self.text, start);
        let byte_end = byte_index(&self.text, end);
        self.text.replace_range(byte_start..byte_end, text);
        let inserted = text.chars().count();
        let delta = inserted as isize - (end - start) as isize;
        let mut spans: Vec<Span> = Vec::new();
        for span in std::mem::take(&mut self.spans) {
            if span.end <= start {
                spans.push(span);
            } else if span.start >= end {
                spans.push(Span {
                    start: (span.start as isize + delta) as usize,
                    end: (span.end as isize + delta) as usize,
                    format: span.format,
                });
            } else {
                if span.start < start {
                    spans.push(Span {
                        start: span.start,
                        end: start,
                        format: span.format.clone(),
                    });
                }
                if span.end > end {
                    spans.push(Span {
                        start: (end as isize + delta) as usize,
                        end: (span.end as isize + delta) as usize,
                        format: span.format,
                    });
                }
            }
        }
        if !format.is_default() {
            spans.push(Span {
                start,
                end: start + inserted,
                format,
            });
        }
        self.spans = spans;
        self.merge_spans();
        self.cursor = start + inserted;
        self.selection = None;
        self.typed_until = (inserted == 1).then_some(self.cursor);
    }

    /// Applies `f` to the format of every char in `range`; with a collapsed
    /// range it changes the typing format instead.
    pub fn apply_format(&mut self, range: Range<usize>, f: impl Fn(&mut Format)) {
        let len = self.len_chars();
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        if start == end {
            f(&mut self.typing);
            return;
        }
        self.push_undo();
        let mut points: Vec<usize> = vec![0, start, end, len];
        for span in &self.spans {
            points.push(span.start);
            points.push(span.end);
        }
        points.sort_unstable();
        points.dedup();
        let old = std::mem::take(&mut self.spans);
        let mut spans: Vec<Span> = Vec::new();
        for window in points.windows(2) {
            let (a, b) = (window[0], window[1]);
            if a == b {
                continue;
            }
            let mut format = old
                .iter()
                .find(|s| s.start <= a && a < s.end)
                .map(|s| s.format.clone())
                .unwrap_or_default();
            if a >= start && b <= end {
                f(&mut format);
            }
            if !format.is_default() {
                spans.push(Span {
                    start: a,
                    end: b,
                    format,
                });
            }
        }
        self.spans = spans;
        self.merge_spans();
        self.typing = self.format_at(self.cursor);
    }

    fn merge_spans(&mut self) {
        self.spans.sort_by_key(|s| s.start);
        let mut merged: Vec<Span> = Vec::with_capacity(self.spans.len());
        for span in std::mem::take(&mut self.spans) {
            if span.start >= span.end || span.format.is_default() {
                continue;
            }
            if let Some(last) = merged.last_mut()
                && last.end == span.start
                && last.format == span.format
            {
                last.end = span.end;
                continue;
            }
            merged.push(span);
        }
        self.spans = merged;
    }

    fn selection_or_cursor(&self) -> Range<usize> {
        match &self.selection {
            Some(range) => range.clone(),
            None => self.cursor..self.cursor,
        }
    }

    pub fn toggle_bold(&mut self) {
        let range = self.selection_or_cursor();
        self.apply_format(range, |f| f.bold = !f.bold);
    }

    pub fn toggle_italic(&mut self) {
        let range = self.selection_or_cursor();
        self.apply_format(range, |f| f.italic = !f.italic);
    }

    pub fn toggle_underline(&mut self) {
        let range = self.selection_or_cursor();
        self.apply_format(range, |f| f.underline = !f.underline);
    }

    pub fn set_size(&mut self, size: FontSizeStep) {
        let range = self.selection_or_cursor();
        self.apply_format(range, |f| f.size = size);
    }

    /// Sets the link of the selection/typing format. The href is validated by
    /// [`safe_href`]; invalid targets clear the link instead of emitting a
    /// dangerous one.
    pub fn set_link(&mut self, href: Option<&str>) {
        let validated = href.and_then(safe_href);
        let range = self.selection_or_cursor();
        self.apply_format(range, |f| f.link = validated.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_replaces_selection_and_keeps_format() {
        let mut doc = RichDocument::from_plain_text("Hello World");
        doc.select(0..5);
        doc.toggle_bold();
        doc.select(0..11);
        doc.insert_text("Bye");
        assert_eq!(doc.to_plain_text(), "Bye");
        assert_eq!(doc.to_safe_html(), "<p><b>Bye</b></p>");
        assert_eq!(doc.cursor(), 3);
        // Typing at the end inherits the format at the cursor.
        doc.insert_text("!");
        assert_eq!(doc.to_safe_html(), "<p><b>Bye!</b></p>");
    }

    #[test]
    fn multibyte_chars_use_char_offsets() {
        let mut doc = RichDocument::from_plain_text("aüé😀b");
        assert_eq!(doc.len_chars(), 5);
        doc.select(1..4);
        doc.toggle_bold();
        assert_eq!(doc.to_safe_html(), "<p>a<b>üé😀</b>b</p>");
        doc.set_cursor(5);
        doc.insert_text("ç");
        assert_eq!(doc.to_plain_text(), "aüé😀bç");
    }

    #[test]
    fn undo_redo_restores_text_and_format() {
        let mut doc = RichDocument::from_plain_text("Hello");
        doc.select(0..5);
        doc.toggle_bold();
        assert_eq!(doc.to_safe_html(), "<p><b>Hello</b></p>");
        assert!(doc.undo());
        assert_eq!(doc.to_safe_html(), "<p>Hello</p>");
        assert!(doc.redo());
        assert_eq!(doc.to_safe_html(), "<p><b>Hello</b></p>");
        doc.insert_text("!");
        assert_eq!(doc.to_plain_text(), "!");
        assert!(doc.undo());
        assert_eq!(doc.to_plain_text(), "Hello");
        assert_eq!(doc.to_safe_html(), "<p><b>Hello</b></p>");
        assert!(doc.undo());
        assert_eq!(doc.to_safe_html(), "<p>Hello</p>");
        assert!(!doc.undo());
        assert!(doc.redo());
    }

    #[test]
    fn collapsed_cursor_changes_typing_format() {
        let mut doc = RichDocument::new();
        doc.set_cursor(0);
        doc.toggle_bold();
        doc.insert_text("fat");
        doc.toggle_bold();
        doc.insert_text(" thin");
        assert_eq!(doc.to_safe_html(), "<p><b>fat</b> thin</p>");
    }
}
