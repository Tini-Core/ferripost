//! Render a limited Markdown subset for Ferris answers using GPUI.
//!
//! Exactly the subset the models actually produce: **bold**, *italic*,
//! `code`, `-` / `1.` lists, `###` headings and `[n]` source references.
//! Deliberately without an HTML parser and without a WebView: the parser
//! returns a structure and rendering builds native elements, so HTML tags
//! in model output stay literal text — never interpreted. Incomplete markup
//! in half-finished streaming texts simply stays plain text.

use crate::type_scale::TypeScale as _;
use std::cell::Cell;
use std::sync::LazyLock;

use gpui::{ClickEvent, Context, ElementId, Window, div, prelude::*, rgb};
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

/// The element type every rendered piece shares so `.children()` iterators
/// stay uniform; each piece gets a unique integer id from the render pass.
type Rendered = gpui::Stateful<gpui::Div>;

fn fresh(ids: &Cell<u64>) -> Rendered {
    let id = ids.get();
    ids.set(id + 1);
    div().id(ElementId::Integer(id))
}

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

fn render_inlines<V: 'static>(
    env: &ComposerEnv,
    inlines: &[FerrisInline],
    cx: &Context<V>,
    on_citation: &(impl Fn(&mut V, u32, &mut Context<V>) + Clone + 'static),
    ids: &Cell<u64>,
) -> Vec<Rendered> {
    let p = env.palette();
    inlines
        .iter()
        .map(|inline| match inline {
            FerrisInline::Text(text) => fresh(ids).text_color(rgb(p.text)).child(text.clone()),
            FerrisInline::Bold(text) => fresh(ids)
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(p.text))
                .child(text.clone()),
            FerrisInline::Italic(text) => fresh(ids)
                .italic()
                .text_color(rgb(p.text2))
                .child(text.clone()),
            FerrisInline::Code(text) => fresh(ids)
                .p_1()
                .rounded_md()
                .bg(rgb(p.accent_subtle))
                .font_family(crate::type_scale::CODE_FONT)
                .text_color(rgb(p.text))
                .child(text.clone()),
            FerrisInline::Source(n) => {
                let index = *n;
                let handler = on_citation.clone();
                fresh(ids)
                    .debug_selector(move || format!("ferris-cite-{index}"))
                    .cursor_pointer()
                    .text_color(rgb(p.accent))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .hover(|el| el.text_color(rgb(p.accent_hover)))
                    .on_click(cx.listener(
                        move |view: &mut V, _: &ClickEvent, _: &mut Window, cx: &mut Context<V>| {
                            handler(view, index, cx);
                        },
                    ))
                    .child(format!("[{index}]"))
            }
        })
        .collect()
}

fn render_block<V: 'static>(
    env: &ComposerEnv,
    block: &FerrisBlock,
    cx: &Context<V>,
    on_citation: &(impl Fn(&mut V, u32, &mut Context<V>) + Clone + 'static),
    ids: &Cell<u64>,
) -> Rendered {
    let p = env.palette();
    match block {
        FerrisBlock::Heading(inlines) => fresh(ids)
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap_1()
            .mt_4()
            .fs_lg()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(p.text))
            .children(render_inlines(env, inlines, cx, on_citation, ids)),
        FerrisBlock::Paragraph(lines) => {
            fresh(ids)
                .flex()
                .flex_col()
                .gap_1()
                .children(lines.iter().map(|line| {
                    fresh(ids)
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap_1()
                        .children(render_inlines(env, line, cx, on_citation, ids))
                }))
        }
        FerrisBlock::List { ordered, items } => {
            let ordered = *ordered;
            fresh(ids)
                .flex()
                .flex_col()
                .gap_1()
                .children(items.iter().enumerate().map(|(i, item)| {
                    let marker = if ordered {
                        format!("{}.", i + 1)
                    } else {
                        "•".to_owned()
                    };
                    fresh(ids)
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(
                            fresh(ids)
                                .flex_none()
                                .text_color(rgb(p.text3))
                                .child(marker),
                        )
                        .child(
                            fresh(ids)
                                .flex()
                                .flex_wrap()
                                .items_baseline()
                                .gap_1()
                                .children(render_inlines(env, item, cx, on_citation, ids)),
                        )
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
) -> gpui::Div {
    let blocks = parse_ferris_markdown(text);
    // High id base: view-level counters start at 0, markdown subtrees never collide.
    let ids = Cell::new(1u64 << 32);
    div()
        .debug_selector(|| "ferris-markdown".into())
        .flex()
        .flex_col()
        .gap_2()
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
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

            // Click each citation chip: the handler receives the cited index.
            for n in [1u32, 2u32] {
                let selector: &'static str = Box::leak(format!("ferris-cite-{n}").into_boxed_str());
                let bounds = cx.debug_bounds(selector).expect("citation chip");
                let center = point(
                    bounds.origin.x + bounds.size.width / 2.0,
                    bounds.origin.y + bounds.size.height / 2.0,
                );
                cx.simulate_click(center, Modifiers::default());
                cx.run_until_parked();
                view.read_with(cx, |harness, _| {
                    assert_eq!(harness.citations.last(), Some(&n));
                });
            }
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
