//! Lines of formatted text with positions for the cursor and the mouse.
//!
//! GPUI shapes a text in one font size only. Here a line may mix sizes, so
//! this module breaks paragraphs into lines itself. All offsets are bytes.

use std::ops::Range;

use gpui::{
    App, Bounds, Hsla, Pixels, Point, ShapedLine, SharedString, Size, TextAlign, TextRun, Window,
    point, px, size,
};
use unicode_segmentation::UnicodeSegmentation;

/// A stretch of text in one style. Stretches cover the text without gaps.
pub struct StyledRun {
    pub range: Range<usize>,
    pub font_size: Pixels,
    /// `len` is ignored.
    pub style: TextRun,
}

struct Piece {
    /// Where the piece starts in the text.
    start: usize,
    x: Pixels,
    line: ShapedLine,
}

struct Row {
    range: Range<usize>,
    top: Pixels,
    height: Pixels,
    pieces: Vec<Piece>,
}

impl Row {
    fn x_for(&self, offset: usize) -> Pixels {
        match self.pieces.iter().rev().find(|piece| piece.start <= offset) {
            Some(piece) => piece.x + piece.line.x_for_index(offset - piece.start),
            None => px(0.),
        }
    }

    fn offset_for(&self, x: Pixels) -> usize {
        match self.pieces.iter().rev().find(|piece| piece.x <= x) {
            Some(piece) => piece.start + piece.line.closest_index_for_x(x - piece.x),
            None => self.range.start,
        }
    }
}

pub struct TextLayout {
    rows: Vec<Row>,
    size: Size<Pixels>,
}

impl TextLayout {
    /// Lays out the text. Without a `width` only line breaks end a line.
    pub fn new(
        text: &str,
        runs: &[StyledRun],
        base: (Pixels, Pixels),
        width: Option<Pixels>,
        window: &Window,
    ) -> Self {
        let (font_size, line_height) = base;
        let mut rows: Vec<Row> = Vec::new();
        let mut start = 0;
        for paragraph in text.split('\n') {
            let range = start..start + paragraph.len();
            start = range.end + 1;
            let lines = match width {
                Some(width) => break_lines(text, &range, runs, width, window),
                None => vec![range],
            };
            for range in lines {
                let pieces = shape(text, &range, runs, window);
                let largest = pieces.iter().map(|piece| piece.line.font_size);
                let scale = largest.fold(font_size, Pixels::max) / font_size;
                rows.push(Row {
                    range,
                    top: px(0.),
                    height: line_height * scale,
                    pieces,
                });
            }
        }
        let mut size = size(px(0.), px(0.));
        for row in &mut rows {
            row.top = size.height;
            size.height += row.height;
            size.width = size.width.max(row.x_for(row.range.end));
        }
        Self { rows, size }
    }

    pub fn size(&self) -> Size<Pixels> {
        self.size
    }

    /// The last line that starts at or before the offset, so the end of a
    /// wrapped line counts as the start of the next one.
    fn row_index(&self, offset: usize) -> usize {
        let after = self.rows.partition_point(|row| row.range.start <= offset);
        after.saturating_sub(1)
    }

    /// Where the cursor stands at an offset.
    pub fn cursor(&self, offset: usize) -> Bounds<Pixels> {
        let row = &self.rows[self.row_index(offset)];
        Bounds::new(point(row.x_for(offset), row.top), size(px(1.5), row.height))
    }

    /// The offset next to a point. Points outside count for the nearest line.
    pub fn offset_at(&self, position: Point<Pixels>) -> usize {
        let after = self.rows.partition_point(|row| row.top <= position.y);
        let index = after.saturating_sub(1);
        let row = &self.rows[index];
        let offset = row.offset_for(position.x);
        // A click behind a wrapped line stays on that line.
        let wraps = self.rows.get(index + 1);
        if offset == row.range.end && wraps.is_some_and(|next| next.range.start == offset) {
            return row.pieces.last().map_or(offset, |piece| {
                let text = piece.line.text.as_str();
                offset - text.graphemes(true).next_back().map_or(0, str::len)
            });
        }
        offset
    }

    /// The offset one line up or down at the same place, if there is a line.
    pub fn vertical(&self, offset: usize, down: bool, x: Pixels) -> Option<usize> {
        let index = self.row_index(offset);
        let target = if down {
            index + 1
        } else {
            index.checked_sub(1)?
        };
        let row = self.rows.get(target)?;
        Some(self.offset_at(point(x, row.top)))
    }

    /// Start and end of the line with this offset.
    pub fn line(&self, offset: usize) -> Range<usize> {
        let index = self.row_index(offset);
        let row = &self.rows[index];
        let mut range = row.range.clone();
        if self
            .rows
            .get(index + 1)
            .is_some_and(|next| next.range.start == range.end)
        {
            range.end = self.offset_at(point(self.size.width + px(1.), row.top));
        }
        range
    }

    /// The boxes that cover a range, one for each line.
    pub fn boxes(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let touched = self
            .rows
            .iter()
            .filter(|row| row.range.start < range.end && row.range.end >= range.start);
        touched
            .map(|row| {
                let from = row.x_for(range.start.max(row.range.start));
                let mut to = row.x_for(range.end.min(row.range.end));
                // A selected line break is visible as well.
                if range.end > row.range.end {
                    to += px(5.);
                }
                Bounds::new(point(from, row.top), size(to - from, row.height))
            })
            .collect()
    }

    /// The colors behind the text. They go below the selection.
    pub fn paint_background(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        self.each_piece(origin, window, cx, |line, at, height, window, cx| {
            line.paint_background(at, height, TextAlign::Left, None, window, cx)
        });
    }

    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        self.each_piece(origin, window, cx, |line, at, height, window, cx| {
            line.paint(at, height, TextAlign::Left, None, window, cx)
        });
    }

    fn each_piece(
        &self,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
        paint: impl Fn(&ShapedLine, Point<Pixels>, Pixels, &mut Window, &mut App) -> gpui::Result<()>,
    ) {
        let visible = window.content_mask().bounds;
        for row in &self.rows {
            let top = origin.y + row.top;
            if top > visible.bottom() || top + row.height < visible.top() {
                continue;
            }
            // Sizes on one line share a baseline.
            let ascent = |piece: &Piece| {
                (row.height - piece.line.ascent - piece.line.descent) / 2. + piece.line.ascent
            };
            let baseline = row.pieces.iter().map(ascent).fold(px(0.), Pixels::max);
            for piece in &row.pieces {
                let at = point(origin.x + piece.x, top + baseline - ascent(piece));
                // A glyph that is missing in the font atlas is no reason to stop.
                let _ = paint(&piece.line, at, row.height, window, cx);
            }
        }
    }
}

/// Shapes one line. Neighbours in the same size are shaped together.
fn shape(text: &str, range: &Range<usize>, runs: &[StyledRun], window: &Window) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut x = px(0.);
    let mut pending: Option<(usize, Pixels, Vec<TextRun>)> = None;
    let mut flush = |pending: Option<(usize, Pixels, Vec<TextRun>)>, end: usize| {
        if let Some((start, font_size, styles)) = pending {
            let content = SharedString::from(text[start..end].to_owned());
            let line = window
                .text_system()
                .shape_line(content, font_size, &styles, None);
            let width = line.width;
            pieces.push(Piece { start, x, line });
            x += width;
        }
    };
    for run in runs {
        let from = run.range.start.max(range.start);
        let to = run.range.end.min(range.end);
        if from >= to {
            continue;
        }
        let style = TextRun {
            len: to - from,
            ..run.style.clone()
        };
        match &mut pending {
            Some((_, font_size, styles)) if *font_size == run.font_size => styles.push(style),
            _ => {
                flush(pending.take(), from);
                pending = Some((from, run.font_size, vec![style]));
            }
        }
    }
    flush(pending, range.end);
    pieces
}

/// Splits a paragraph so that every line fits. Words stay whole unless a
/// single word is wider than the line.
fn break_lines(
    text: &str,
    range: &Range<usize>,
    runs: &[StyledRun],
    width: Pixels,
    window: &Window,
) -> Vec<Range<usize>> {
    let whole = Row {
        range: range.clone(),
        top: px(0.),
        height: px(0.),
        pieces: shape(text, range, runs, window),
    };
    if whole.x_for(range.end) <= width {
        return vec![range.clone()];
    }
    let mut lines = Vec::new();
    let mut line_start = range.start;
    let mut line_x = px(0.);
    let mut at = range.start;
    for word in text[range.clone()].split_inclusive(char::is_whitespace) {
        let word_start = at;
        at += word.len();
        // Spaces at the end of a line may hang over.
        let visible_end = word_start + word.trim_end().len();
        if whole.x_for(visible_end) - line_x <= width {
            continue;
        }
        if word_start > line_start {
            lines.push(line_start..word_start);
            line_start = word_start;
            line_x = whole.x_for(word_start);
        }
        for (index, _) in text[word_start..visible_end].grapheme_indices(true) {
            let end = word_start + index;
            let next = text[end..visible_end]
                .graphemes(true)
                .next()
                .map_or(end, |grapheme| end + grapheme.len());
            if end > line_start && whole.x_for(next) - line_x > width {
                lines.push(line_start..end);
                line_start = end;
                line_x = whole.x_for(end);
            }
        }
    }
    lines.push(line_start..range.end);
    lines
}

/// A solid color for a run without decoration.
pub fn plain_run(font: gpui::Font, color: Hsla) -> TextRun {
    TextRun {
        len: 0,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}
