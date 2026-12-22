//! Render a limited Markdown subset for Ferris answers using GPUI.
//!
//! Exactly the subset the models actually produce: **bold**, *italic*,
//! `code`, `-` / `1.` lists, `###` headings and `[n]` source references.
//! Deliberately without an HTML parser and without a WebView: the parser
//! returns a structure and rendering builds native elements, so HTML tags
//! in model output stay literal text — never interpreted. Incomplete markup
//! in half-finished streaming texts simply stays plain text.

use std::cell::Cell;
use std::sync::LazyLock;

use gpui::{
    Context, Div, FontStyle, FontWeight, HighlightStyle, InteractiveText, StyledText, div,
    prelude::*, px, rgb,
};
use regex::Regex;

use crate::composer::ComposerEnv;

/// One inline piece of Ferris answer line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FerrisInline {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
    /// A `[n]` source citation; `n` matches `FerrisSource::index`.
    Source(u32),
}

/// One block of Ferris answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FerrisBlock {
    Paragraph(Vec<Vec<FerrisInline>>),
    Heading(Vec<FerrisInline>),
    List {
        ordered: bool,
        items: Vec<Vec<FerrisInline>>,
    },
}

static INLINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\*\*([^*\n]+)\*\*)|(\*([^*\n]+)\*)|(`([^`\n]+)`)|(\[(\d{1,3})\])")
        .expect("valid inline regex")
});
static BULLET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[-*•]\s+(.*)$").expect("valid bullet regex"));
static ORDERED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\d{1,3}[.)]\s+(.*)$").expect("valid ordered regex"));
static HEADING_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#{1,4}\s+(.*)$").expect("valid heading regex"));
static BOLD_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\*\*[^*]+\*\*:?$").expect("valid bold-line regex"));

/// Parses the digits of a `[n]` citation (1–3 ASCII digits, always valid).
fn citation_number(digits: &str) -> u32 {
    digits
        .bytes()
        .fold(0u32, |acc, b| acc * 10 + u32::from(b - b'0'))
}

/// Splits a line into inline pieces; incomplete markers stay text.
pub fn parse_inlines(line: &str) -> Vec<FerrisInline> {
    let mut out: Vec<FerrisInline> = Vec::new();
    let mut pos = 0usize;
    for caps in INLINE_RE.captures_iter(line) {
        let Some(whole) = caps.get(0) else {
            continue;
        };
        if whole.start() > pos {
            out.push(FerrisInline::Text(line[pos..whole.start()].to_owned()));
        }
        if let Some(m) = caps.get(2) {
            out.push(FerrisInline::Bold(m.as_str().to_owned()));
        } else if let Some(m) = caps.get(4) {
            out.push(FerrisInline::Italic(m.as_str().to_owned()));
        } else if let Some(m) = caps.get(6) {
            out.push(FerrisInline::Code(m.as_str().to_owned()));
        } else if let Some(m) = caps.get(8) {
            out.push(FerrisInline::Source(citation_number(m.as_str())));
        }
        pos = whole.end();
    }
    if pos < line.len() {
        out.push(FerrisInline::Text(line[pos..].to_owned()));
    }
    out
}

fn flush_paragraph(blocks: &mut Vec<FerrisBlock>, paragraph: &mut Vec<Vec<FerrisInline>>) {
    if !paragraph.is_empty() {
        blocks.push(FerrisBlock::Paragraph(std::mem::take(paragraph)));
    }
}

fn flush_list(blocks: &mut Vec<FerrisBlock>, list: &mut Option<(bool, Vec<Vec<FerrisInline>>)>) {
    if let Some((ordered, items)) = list.take() {
        blocks.push(FerrisBlock::List { ordered, items });
    }
}

/// Splits the answer text into blocks (paragraphs, lists, headings).
pub fn parse_ferris_markdown(text: &str) -> Vec<FerrisBlock> {
    let mut blocks: Vec<FerrisBlock> = Vec::new();
    let mut paragraph: Vec<Vec<FerrisInline>> = Vec::new();
    let mut list: Option<(bool, Vec<Vec<FerrisInline>>)> = None;

    for raw_line in text.split('\n') {
        let line = raw_line.trim_end();
        if line.trim().is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_list(&mut blocks, &mut list);
            continue;
        }
        if let Some(caps) = HEADING_RE.captures(line) {
            flush_paragraph(&mut blocks, &mut paragraph);
            flush_list(&mut blocks, &mut list);
            let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            blocks.push(FerrisBlock::Heading(parse_inlines(inner)));
            continue;
        }
        let bullet = BULLET_RE.captures(line);
        let ordered = ORDERED_RE.captures(line);
        if bullet.is_some() || ordered.is_some() {
            flush_paragraph(&mut blocks, &mut paragraph);
            let is_ordered = bullet.is_none() && ordered.is_some();
            let start_new =
                !matches!(&list, Some((list_ordered, _)) if *list_ordered == is_ordered);
            if start_new {
                flush_list(&mut blocks, &mut list);
                list = Some((is_ordered, Vec::new()));
            }
            // A bullet wins over an ordered marker on the same line (TS: `bullet ?? ordered`).
            let caps = bullet.or(ordered);
            if let Some((_, items)) = &mut list
                && let Some(caps) = caps
                && let Some(m) = caps.get(1)
            {
                items.push(parse_inlines(m.as_str()));
            }
            continue;
        }
        flush_list(&mut blocks, &mut list);
        let trimmed = line.trim();
        // A full **bold** line acts like a subheading (common model pattern).
        if BOLD_LINE_RE.is_match(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph);
            blocks.push(FerrisBlock::Heading(parse_inlines(trimmed)));
            continue;
        }
        paragraph.push(parse_inlines(line));
    }
    flush_paragraph(&mut blocks, &mut paragraph);
    flush_list(&mut blocks, &mut list);
    blocks
}

/// Collects the `[n]` indices cited in the answer text — in order of first
/// occurrence, without duplicates. Uses the same parser as rendering: it
/// counts exactly what would be clickable there (an `[n]` inside a code
/// span, for instance, would not).
pub fn cited_source_indices(text: &str) -> Vec<u32> {
    fn collect(inlines: &[FerrisInline], seen: &mut Vec<u32>) {
        for inline in inlines {
            if let FerrisInline::Source(n) = inline
                && !seen.contains(n)
            {
                seen.push(*n);
            }
        }
    }
    let mut seen = Vec::new();
    for block in parse_ferris_markdown(text) {
        match &block {
            FerrisBlock::Heading(inlines) => collect(inlines, &mut seen),
            FerrisBlock::List { items, .. } => {
                for item in items {
                    collect(item, &mut seen);
                }
            }
            FerrisBlock::Paragraph(lines) => {
                for line in lines {
                    collect(line, &mut seen);
                }
            }
        }
    }
    seen
}

/// Draws a line as one text, so that it wraps like a sentence.
fn render_line<V: 'static>(
    env: &ComposerEnv,
    inlines: &[FerrisInline],
    cx: &Context<V>,
    on_citation: &(impl Fn(&mut V, u32, &mut Context<V>) + Clone + 'static),
    ids: &Cell<usize>,
) -> InteractiveText {
    let p = env.palette();
    let mut text = String::new();
    let mut marks = Vec::new();
    let mut citations = Vec::new();
    for inline in inlines {
        let start = text.len();
        let style = match inline {
            FerrisInline::Text(part) => {
                text.push_str(part);
                continue;
            }
            FerrisInline::Bold(part) => {
                text.push_str(part);
                HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                }
            }
            FerrisInline::Italic(part) => {
                text.push_str(part);
                HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                }
            }
            FerrisInline::Code(part) => {
                text.push_str(part);
                HighlightStyle {
                    background_color: Some(rgb(p.selected).into()),
                    ..Default::default()
                }
            }
            FerrisInline::Source(n) => {
                text.push_str(&format!("[{n}]"));
                citations.push((start..text.len(), *n));
                HighlightStyle {
                    color: Some(rgb(p.accent).into()),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                }
            }
        };
        marks.push((start..text.len(), style));
    }
    let id = ids.get();
    ids.set(id + 1);
    let (ranges, sources): (Vec<_>, Vec<_>) = citations.into_iter().unzip();
    let handler = on_citation.clone();
    let open = cx.listener(move |view: &mut V, n: &u32, _, cx| handler(view, *n, cx));
    InteractiveText::new(
        ("ferris-line", id),
        StyledText::new(text).with_highlights(marks),
    )
    .on_click(ranges, move |i, window, cx| {
        if let Some(n) = sources.get(i) {
            open(n, window, cx);
        }
    })
}

fn render_block<V: 'static>(
    env: &ComposerEnv,
    block: &FerrisBlock,
    cx: &Context<V>,
    on_citation: &(impl Fn(&mut V, u32, &mut Context<V>) + Clone + 'static),
    ids: &Cell<usize>,
) -> Div {
    let line = |inlines: &Vec<FerrisInline>| {
        div()
            .w_full()
            .child(render_line(env, inlines, cx, on_citation, ids))
    };
    let block_div = || div().flex().flex_col().w_full();
    match block {
        FerrisBlock::Heading(inlines) => line(inlines)
            .mt(px(14.))
            .mb(px(6.))
            .font_weight(FontWeight::SEMIBOLD),
        FerrisBlock::Paragraph(lines) => block_div().mb(px(10.)).children(lines.iter().map(line)),
        FerrisBlock::List { ordered, items } => {
            block_div()
                .mb(px(10.))
                .gap(px(2.))
                .children(items.iter().enumerate().map(|(i, item)| {
                    let marker = if *ordered {
                        format!("{}.", i + 1)
                    } else {
                        "•".to_owned()
                    };
                    div()
                        .flex()
                        .w_full()
                        .child(div().flex_none().w(px(22.)).pl(px(6.)).child(marker))
                        .child(line(item).flex_1().min_w_0())
                }))
        }
    }
}

/// Renders Ferris answer as native GPUI elements.
///
/// `[n]` citations become clickable accent chips that invoke `on_citation`
/// with the cited index — the host maps it to the cited thread/message.
/// No HTML is ever interpreted: tags stay literal text.
pub fn render_markdown<V: 'static>(
    env: &ComposerEnv,
    text: &str,
    cx: &Context<V>,
    on_citation: impl Fn(&mut V, u32, &mut Context<V>) + Clone + 'static,
) -> Div {
    let blocks = parse_ferris_markdown(text);
    let ids = Cell::new(0);
    div()
        .debug_selector(|| "ferris-markdown".into())
        .flex()
        .flex_col()
        .w_full()
        .children(
            blocks
                .iter()
                .map(|block| render_block(env, block, cx, &on_citation, &ids)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::{Modifiers, TestAppContext, point};

    #[test]
    fn parses_headings_and_bold_lines() {
        let blocks = parse_ferris_markdown("### Overview\nSome text\n\n**Key point**\nmore");
        assert_eq!(
            blocks,
            vec![
                FerrisBlock::Heading(vec![FerrisInline::Text("Overview".to_owned())]),
                FerrisBlock::Paragraph(vec![vec![FerrisInline::Text("Some text".to_owned())]]),
                FerrisBlock::Heading(vec![FerrisInline::Bold("Key point".to_owned())]),
                FerrisBlock::Paragraph(vec![vec![FerrisInline::Text("more".to_owned())]]),
            ]
        );
    }

    #[test]
    fn parses_bullet_and_ordered_lists() {
        let blocks = parse_ferris_markdown("- one\n- two\n\n1. first\n2. second");
        assert_eq!(
            blocks,
            vec![
                FerrisBlock::List {
                    ordered: false,
                    items: vec![
                        vec![FerrisInline::Text("one".to_owned())],
                        vec![FerrisInline::Text("two".to_owned())],
                    ],
                },
                FerrisBlock::List {
                    ordered: true,
                    items: vec![
                        vec![FerrisInline::Text("first".to_owned())],
                        vec![FerrisInline::Text("second".to_owned())],
                    ],
                },
            ]
        );
        // A list of a different kind starts a new list block.
        let mixed = parse_ferris_markdown("- a\n1. b");
        assert_eq!(mixed.len(), 2);
    }

    #[test]
    fn parses_bold_italic_code_inlines() {
        assert_eq!(
            parse_inlines("a **b** c *d* e `f` g"),
            vec![
                FerrisInline::Text("a ".to_owned()),
                FerrisInline::Bold("b".to_owned()),
                FerrisInline::Text(" c ".to_owned()),
                FerrisInline::Italic("d".to_owned()),
                FerrisInline::Text(" e ".to_owned()),
                FerrisInline::Code("f".to_owned()),
                FerrisInline::Text(" g".to_owned()),
            ]
        );
    }

    #[test]
    fn citations_extract_in_first_occurrence_order() {
        assert_eq!(
            cited_source_indices("See [2] and [1] and [2] again."),
            vec![2, 1]
        );
        // An [n] inside a code span is not a citation.
        assert_eq!(cited_source_indices("Run `[1]` then see [3]."), vec![3]);
        assert_eq!(cited_source_indices("no citations"), Vec::<u32>::new());
        // Citations in headings and list items count too.
        assert_eq!(cited_source_indices("### Top [1]\n- item [2]"), vec![1, 2]);
    }

    #[test]
    fn html_tags_stay_literal_text() {
        let blocks = parse_ferris_markdown("<b>bold</b> <script>alert(1)</script> [1]");
        let FerrisBlock::Paragraph(lines) = &blocks[0] else {
            panic!("expected paragraph");
        };
        let text: String = lines[0]
            .iter()
            .map(|inline| match inline {
                FerrisInline::Text(t)
                | FerrisInline::Bold(t)
                | FerrisInline::Italic(t)
                | FerrisInline::Code(t) => t.as_str(),
                FerrisInline::Source(_) => "[n]",
            })
            .collect();
        assert!(text.contains("<b>bold</b>"));
        assert!(text.contains("<script>alert(1)</script>"));
        assert_eq!(
            cited_source_indices("<b>bold</b> <script>alert(1)</script> [1]"),
            vec![1]
        );
    }

    #[test]
    fn incomplete_markup_stays_plain_text() {
        // Half-finished streaming text: markers never closed stay text.
        assert_eq!(
            parse_inlines("a **bold and `code"),
            vec![FerrisInline::Text("a **bold and `code".to_owned())]
        );
        assert_eq!(
            parse_inlines("see [12"),
            vec![FerrisInline::Text("see [12".to_owned())]
        );
    }

    struct Harness {
        env: ComposerEnv,
        text: String,
        citations: Vec<u32>,
    }

    impl gpui::Render for Harness {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let text = self.text.clone();
            render_markdown(
                &self.env,
                &text,
                cx,
                |view: &mut Self, n: u32, cx: &mut Context<Self>| {
                    view.citations.push(n);
                    cx.notify();
                },
            )
        }
    }

    #[gpui::test]
    fn renders_and_citations_are_clickable_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (view, cx) = cx.add_window_view(|_, _| Harness {
                env,
                text: "Answer with [1] and [2].".to_owned(),
                citations: Vec::new(),
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("ferris-markdown").is_some());

            // The numbers in the text are links, the words around them are not.
            let line = cx.debug_bounds("ferris-markdown").expect("answer");
            for x in 0..40 {
                let at = point(line.left() + px(x as f32 * 6.), line.top() + px(10.));
                cx.simulate_click(at, Modifiers::default());
            }
            view.update(cx, |harness, _| {
                assert!(harness.citations.len() < 12);
                harness.citations.dedup();
            });
            view.read_with(cx, |harness, _| {
                assert_eq!(harness.citations, vec![1, 2]);
            });
        }
    }

    #[gpui::test]
    fn renders_headings_lists_and_code_chips(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::De);
        let (_view, cx) = cx.add_window_view(|_, _| Harness {
            env,
            text: "### Head\n- one\n- two\n\n1. first\n\nText with `code` and **bold**.".to_owned(),
            citations: Vec::new(),
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("ferris-markdown").is_some());
    }
}
