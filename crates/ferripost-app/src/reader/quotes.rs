//! Quote-history splitting.
//!
//! Reply history ("On … wrote:", "Am … schrieb …:", `>` blocks, Gmail/Apple/
//! Outlook quote containers) is contained again in every reply and otherwise
//! makes threads unreadable, so it is split off behind a collapsible toggle.
//!
//! The HTML splitter parses with html5ever (never regex) and reproduces the
//! renderer's `Range.setStartBefore(first)` semantics: the first quote
//! container in document order plus everything after it moves into the quoted
//! part, with partially-split ancestors cloned into both sides like
//! `Range.extractContents()` does. Traversal depth is bounded (fail-closed:
//! deeper subtrees are dropped from the split output, exactly like the mail
//! sanitizer drops them), so adversarially nested markup cannot overflow the
//! stack. The split output is always sanitized again by
//! `ferripost_security::MailHtmlSanitizer` before rendering.

use std::cell::RefCell;
use std::sync::LazyLock;

use ferripost_core::contained;
use ferripost_db::repos::html_to_text;
use ferripost_security::MAX_DOM_DEPTH;
use markup5ever::interface::QuirksMode;
use markup5ever::tendril::TendrilSink;
use markup5ever::{Attribute, QualName};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};
use regex::Regex;

static TEXT_MARKERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^Am .{4,80} schrieb .{2,120}:\s*$",
        r"^On .{4,120} wrote:\s*$",
        r"^Le .{4,80} a écrit\s*:\s*$",
        r"(?i)^-{2,}\s*(Original Message|Ursprüngliche Nachricht|Forwarded message|Weitergeleitete Nachricht)\s*-*\s*$",
        r"^_{10,}\s*$",
        r"^Von:\s.+$",
    ]
    .iter()
    .map(|pattern| Regex::new(pattern).expect("valid quote marker regex"))
    .collect()
});

/// Splits quoted reply history off a plain-text body. Returns the visible
/// text and, when a quote was found, the quoted history.
pub fn split_text_quote(text: &str) -> (String, Option<String>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut cut: Option<usize> = None;
    for (i, raw) in lines.iter().enumerate() {
        let line = raw.trim();
        if TEXT_MARKERS.iter().any(|rx| rx.is_match(line)) {
            cut = Some(i);
            break;
        }
        // Start of a contiguous > quote block (at least 2 lines).
        let next_is_quote = lines
            .get(i + 1)
            .is_some_and(|next| next.trim().starts_with('>'));
        if line.starts_with('>') && next_is_quote {
            cut = Some(i);
            break;
        }
    }
    let Some(cut) = cut else {
        return (text.to_owned(), None);
    };
    if cut == 0 {
        return (text.to_owned(), None);
    }
    let visible = lines[..cut].join("\n");
    let visible = visible.trim_end();
    let quoted = lines[cut..].join("\n");
    let quoted = quoted.trim();
    if visible.is_empty() {
        return (text.to_owned(), None);
    }
    let quoted = if quoted.is_empty() {
        None
    } else {
        Some(quoted.to_owned())
    };
    (visible.to_owned(), quoted)
}

/// What the sender of a reply wrote, for a model that reads the whole
/// conversation anyway. Unlike [`split_text_quote`] it keeps answers that stand
/// between the quoted lines.
pub fn own_words(plain: Option<&str>, html: Option<&str>) -> String {
    let Some(text) = plain.filter(|text| !text.trim().is_empty()) else {
        return contained(|| html_to_text(&split_html_quote(html.unwrap_or("")).0))
            .unwrap_or_default();
    };
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let is_quoted = |line: &str| line.trim_start().starts_with('>');
    let mut own: Vec<&str> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if is_quoted(line) {
            continue;
        }
        if TEXT_MARKERS.iter().any(|rx| rx.is_match(line.trim())) {
            let next = lines[at + 1..].iter().find(|line| !line.trim().is_empty());
            if next.is_some_and(|next| is_quoted(next)) {
                continue;
            }
            // Outlook quotes without marks: everything below is history.
            break;
        }
        own.push(line);
    }
    let own = own.join("\n").trim().to_owned();
    if own.is_empty() { text.to_owned() } else { own }
}

/// Class tokens that mark a quote container (the renderer's
/// `HTML_QUOTE_SELECTORS`).
const QUOTE_CLASSES: [&str; 4] = [
    "gmail_quote",
    "yahoo_quoted",
    "moz-cite-prefix",
    "protonmail_quote",
];

/// Outlook's reply/forward divider id (`#divRplyFwdMsg`).
const OUTLOOK_QUOTE_ID: &str = "divRplyFwdMsg";

fn attr_value(attrs: &RefCell<Vec<Attribute>>, name: &str) -> Option<String> {
    attrs
        .borrow()
        .iter()
        .find(|a| a.name.local.eq_str_ignore_ascii_case(name))
        .map(|a| a.value.as_ref().to_string())
}

/// True when the element matches one of the quote selectors:
/// `.gmail_quote`, `blockquote[type="cite"]`, `#divRplyFwdMsg`,
/// `.yahoo_quoted`, `.moz-cite-prefix`, `.protonmail_quote`.
fn is_quote_element(name: &QualName, attrs: &RefCell<Vec<Attribute>>) -> bool {
    if name.local.eq_str_ignore_ascii_case("blockquote")
        && attr_value(attrs, "type").is_some_and(|v| v.eq_ignore_ascii_case("cite"))
    {
        return true;
    }
    if attr_value(attrs, "id").is_some_and(|v| v == OUTLOOK_QUOTE_ID) {
        return true;
    }
    attr_value(attrs, "class").is_some_and(|class| {
        class
            .split_ascii_whitespace()
            .any(|token| QUOTE_CLASSES.contains(&token))
    })
}

/// Deep-clones a subtree. Depth-bounded: beyond [`MAX_DOM_DEPTH`] only the
/// node shell is cloned (children dropped), so deep markup cannot overflow
/// the stack; the sanitizer drops such subtrees anyway.
fn deep_clone(node: &Handle, depth: usize) -> Handle {
    let data = clone_shell_data(&node.data);
    let handle = Node::new(data);
    if depth > MAX_DOM_DEPTH {
        return handle;
    }
    let children: Vec<Handle> = node
        .children
        .borrow()
        .iter()
        .map(|child| deep_clone(child, depth + 1))
        .collect();
    *handle.children.borrow_mut() = children;
    handle
}

/// Clones a node's own data (tag, attributes, text) without its children.
fn clone_shell_data(data: &NodeData) -> NodeData {
    match data {
        NodeData::Document => NodeData::Document,
        NodeData::Doctype {
            name,
            public_id,
            system_id,
        } => NodeData::Doctype {
            name: name.clone(),
            public_id: public_id.clone(),
            system_id: system_id.clone(),
        },
        NodeData::Text { contents } => NodeData::Text {
            contents: RefCell::new(contents.borrow().clone()),
        },
        NodeData::Comment { contents } => NodeData::Comment {
            contents: contents.clone(),
        },
        NodeData::Element {
            name,
            attrs,
            mathml_annotation_xml_integration_point,
            ..
        } => NodeData::Element {
            name: name.clone(),
            attrs: RefCell::new(attrs.borrow().clone()),
            template_contents: RefCell::new(None),
            mathml_annotation_xml_integration_point: *mathml_annotation_xml_integration_point,
        },
        NodeData::ProcessingInstruction { target, contents } => NodeData::ProcessingInstruction {
            target: target.clone(),
            contents: contents.clone(),
        },
    }
}

/// Builds a copy of `node`'s shell wrapping `children`.
fn shell_with_children(node: &Handle, children: Vec<Handle>) -> Handle {
    let handle = Node::new(clone_shell_data(&node.data));
    *handle.children.borrow_mut() = children;
    handle
}

/// The result of splitting one node: the part before the quote, the part
/// from the quote on, and whether a quote container was found inside.
struct Split {
    before: Option<Handle>,
    after: Option<Handle>,
    found: bool,
}

/// Recursively splits a node at the first quote container in document order,
/// cloning partially-split ancestors into both sides (the
/// `Range.extractContents()` behaviour). Depth-bounded like [`deep_clone`].
fn split_node(node: &Handle, depth: usize) -> Split {
    if let NodeData::Element { name, attrs, .. } = &node.data
        && is_quote_element(name, attrs)
    {
        return Split {
            before: None,
            after: Some(deep_clone(node, depth)),
            found: true,
        };
    }
    if depth > MAX_DOM_DEPTH {
        // Opaque subtree: keep it whole on the visible side; a quote container
        // this deep is unreachable and the sanitizer drops the subtree anyway.
        return Split {
            before: Some(deep_clone(node, depth)),
            after: None,
            found: false,
        };
    }
    if !matches!(&node.data, NodeData::Element { .. } | NodeData::Document) {
        return Split {
            before: Some(deep_clone(node, depth)),
            after: None,
            found: false,
        };
    }
    let children: Vec<Handle> = node.children.borrow().clone();
    let mut before_kids: Vec<Handle> = Vec::new();
    let mut after_kids: Vec<Handle> = Vec::new();
    let mut found = false;
    for child in &children {
        if found {
            after_kids.push(deep_clone(child, depth + 1));
            continue;
        }
        let split = split_node(child, depth + 1);
        if split.found {
            found = true;
        }
        if let Some(before) = split.before {
            before_kids.push(before);
        }
        if let Some(after) = split.after {
            after_kids.push(after);
        }
    }
    if found {
        Split {
            before: Some(shell_with_children(node, before_kids)),
            after: Some(shell_with_children(node, after_kids)),
            found: true,
        }
    } else {
        Split {
            before: Some(shell_with_children(node, before_kids)),
            after: None,
            found: false,
        }
    }
}

/// Finds the first `<body>` element (iterative, like the sanitizer).
fn find_body(node: &Handle) -> Option<Handle> {
    let mut stack: Vec<Handle> = vec![node.clone()];
    while let Some(current) = stack.pop() {
        if let NodeData::Element { name, .. } = &current.data
            && name.local.eq_str_ignore_ascii_case("body")
        {
            return Some(current);
        }
        let children: Vec<Handle> = current.children.borrow().clone();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    None
}

/// Serializes a list of nodes the way `innerHTML` would (html5ever escaping,
/// void elements, attribute quoting).
fn serialize_nodes(nodes: &[Handle]) -> String {
    let root = Node::new(NodeData::Document);
    *root.children.borrow_mut() = nodes.to_vec();
    let mut bytes: Vec<u8> = Vec::new();
    if html5ever::serialize(
        &mut bytes,
        &SerializableHandle::from(root),
        Default::default(),
    )
    .is_err()
    {
        return String::new();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Whether a reader would see anything of these nodes. An empty line or a
/// style sheet is nothing.
fn shows_something(nodes: &[Handle]) -> bool {
    let mut stack = nodes.to_vec();
    while let Some(node) = stack.pop() {
        match &node.data {
            NodeData::Text { contents } if !contents.borrow().trim().is_empty() => return true,
            NodeData::Element { name, .. } => match name.local.as_ref() {
                "img" => return true,
                "style" | "script" | "title" => {}
                _ => stack.extend(node.children.borrow().iter().cloned()),
            },
            _ => {}
        }
    }
    false
}

/// The `<style>` elements below a node, in their order.
fn style_sheets(node: &Handle) -> Vec<Handle> {
    let mut found = Vec::new();
    let mut stack = vec![node.clone()];
    while let Some(node) = stack.pop() {
        if let NodeData::Element { name, .. } = &node.data
            && name.local.eq_str_ignore_ascii_case("style")
        {
            found.push(deep_clone(&node, 0));
            continue;
        }
        stack.extend(node.children.borrow().iter().rev().cloned());
    }
    found
}

/// Writes one side of the split as a mail of its own, with everything that
/// decides about the look of the whole: its style sheets, the attributes of
/// `<body>` and the kind of layout.
fn part_of_mail(dom: &RcDom, body: &Handle, styles: Vec<Handle>, content: Vec<Handle>) -> String {
    let mut nodes = styles;
    let plain_body =
        matches!(&body.data, NodeData::Element { attrs, .. } if attrs.borrow().is_empty());
    if plain_body {
        nodes.extend(content);
    } else {
        nodes.push(shell_with_children(body, content));
    }
    let html = serialize_nodes(&nodes);
    if dom.quirks_mode.get() == QuirksMode::NoQuirks {
        format!("<!doctype html>{}", html.trim())
    } else {
        html.trim().to_owned()
    }
}

/// Splits quoted reply history off an HTML body. Returns the visible HTML
/// and, when a quote container was found, the quoted HTML (the container plus
/// everything after it). Falls back to the unchanged input when there is no
/// quote or nothing to see on one side, as in a forwarded mail without words of
/// its own.
pub fn split_html_quote(html: &str) -> (String, Option<String>) {
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
    let Some(body) = find_body(&dom.document) else {
        return (html.to_owned(), None);
    };
    let children: Vec<Handle> = body.children.borrow().clone();
    let mut before: Vec<Handle> = Vec::new();
    let mut after: Vec<Handle> = Vec::new();
    let mut found = false;
    for child in &children {
        if found {
            after.push(deep_clone(child, 1));
            continue;
        }
        let split = split_node(child, 1);
        if split.found {
            found = true;
        }
        if let Some(node) = split.before {
            before.push(node);
        }
        if let Some(node) = split.after {
            after.push(node);
        }
    }
    if !found {
        return (html.to_owned(), None);
    }
    if !shows_something(&before) || !shows_something(&after) {
        return (html.to_owned(), None);
    }
    body.children.borrow_mut().clear();
    // Copied for each side: a tree takes its nodes along when it is dropped.
    let styles = style_sheets(&dom.document);
    let mut all_styles = style_sheets(&dom.document);
    all_styles.extend(before.iter().flat_map(style_sheets));
    let visible = part_of_mail(&dom, &body, styles, before);
    let quoted = part_of_mail(&dom, &body, all_styles, after);
    (visible, Some(quoted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_quote_splits_english_wrote_line() {
        let text = "Thanks, see you then!\n\nOn Mon, 7 Jul 2026 at 09:12, Anna <anna@example.com> wrote:\n> Hi,\n> see you at 10?";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, "Thanks, see you then!");
        assert_eq!(
            quoted.as_deref(),
            Some(
                "On Mon, 7 Jul 2026 at 09:12, Anna <anna@example.com> wrote:\n> Hi,\n> see you at 10?"
            )
        );
    }

    #[test]
    fn text_quote_splits_german_schrieb_line() {
        let text = "Alles klar!\n\nAm 07.07.2026 um 09:12 schrieb Max Mustermann <max@example.com>:\n> Hallo,";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, "Alles klar!");
        assert!(quoted.is_some());
        assert!(quoted.expect("quoted").starts_with("Am 07.07.2026"));
    }

    #[test]
    fn text_quote_splits_contiguous_gt_block() {
        let text = "Ok!\n> line one\n> line two\n> line three";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, "Ok!");
        assert_eq!(
            quoted.as_deref(),
            Some("> line one\n> line two\n> line three")
        );
    }

    #[test]
    fn text_quote_ignores_single_gt_line_and_inline_markers() {
        // A single > line is not a quote block.
        let text = "Ok!\n> just one line";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, text);
        assert_eq!(quoted, None);
        // A marker must span the whole (trimmed) line.
        let text = "On purpose wrote: not a marker line";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, text);
        assert_eq!(quoted, None);
    }

    #[test]
    fn text_quote_splits_forward_headers_and_von() {
        let text = "FYI\n\n---------- Forwarded message ---------\nFrom: a@example.com";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, "FYI");
        assert!(quoted.is_some());

        let text = "Hallo\nVon: Max Mustermann\nGesendet: Montag";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, "Hallo");
        assert!(quoted.is_some());
    }

    #[test]
    fn text_quote_returns_input_when_nothing_found() {
        let text = "Just a plain message\nwith two lines";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, text);
        assert_eq!(quoted, None);
        // Marker on the first line: nothing visible would remain.
        let text = "On today wrote:\n> quoted";
        let (visible, quoted) = split_text_quote(text);
        assert_eq!(visible, text);
        assert_eq!(quoted, None);
    }

    #[test]
    fn html_quote_splits_gmail_quote() {
        let html = "<div dir=\"ltr\">Hi Anna,</div><div>see you at 10</div><div class=\"gmail_quote\"><div>On Mon wrote Anna:</div><blockquote>hi</blockquote></div>";
        let (visible, quoted) = split_html_quote(html);
        assert!(visible.contains("Hi Anna,"), "visible: {visible}");
        assert!(visible.contains("see you at 10"), "visible: {visible}");
        assert!(!visible.contains("gmail_quote"), "visible: {visible}");
        let quoted = quoted.expect("quoted part");
        assert!(quoted.contains("gmail_quote"), "quoted: {quoted}");
        assert!(quoted.contains("On Mon wrote Anna:"), "quoted: {quoted}");
    }

    #[test]
    fn html_quote_splits_blockquote_cite() {
        let html = "<p>Answer</p><blockquote type=\"cite\">original text</blockquote><p>signature remnant</p>";
        let (visible, quoted) = split_html_quote(html);
        assert_eq!(visible, "<p>Answer</p>");
        let quoted = quoted.expect("quoted part");
        assert!(quoted.contains("blockquote"), "quoted: {quoted}");
        assert!(quoted.contains("original text"), "quoted: {quoted}");
        // Everything after the quote container moves too.
        assert!(quoted.contains("signature remnant"), "quoted: {quoted}");
    }

    #[test]
    fn html_quote_splits_outlook_div_and_nested_containers() {
        let html = "<div>visible</div><div id=\"divRplyFwdMsg\">-----Original Message-----</div>";
        let (visible, quoted) = split_html_quote(html);
        assert_eq!(visible, "<div>visible</div>");
        assert!(quoted.expect("quoted").contains("Original Message"));

        // A quote container nested inside a wrapper: the wrapper is cloned
        // into both sides like Range.extractContents() does.
        let html = "<div><p>keep me</p><div class=\"gmail_quote\">quoted</div><p>after</p></div>";
        let (visible, quoted) = split_html_quote(html);
        assert!(visible.contains("keep me"), "visible: {visible}");
        assert!(!visible.contains("quoted"), "visible: {visible}");
        let quoted = quoted.expect("quoted part");
        assert!(quoted.contains("gmail_quote"), "quoted: {quoted}");
        assert!(quoted.contains("after"), "quoted: {quoted}");
    }

    #[test]
    fn both_sides_keep_the_look_of_the_mail() {
        let html = "<!doctype html><html><head><style>.a{color:red}</style></head>\
            <body bgcolor=\"#eee\"><style>.b{color:blue}</style><p class=\"a\">new</p>\
            <div class=\"gmail_quote\">old</div></body></html>";
        let (visible, quoted) = split_html_quote(html);
        assert_eq!(
            visible,
            "<!doctype html><style>.a{color:red}</style><body bgcolor=\"#eee\">\
             <style>.b{color:blue}</style><p class=\"a\">new</p></body>"
        );
        assert_eq!(
            quoted.as_deref(),
            Some(
                "<!doctype html><style>.a{color:red}</style><style>.b{color:blue}</style>\
                 <body bgcolor=\"#eee\"><div class=\"gmail_quote\">old</div></body>"
            )
        );
    }

    #[test]
    fn a_forwarded_mail_without_own_words_is_shown() {
        let html = "<div dir=\"ltr\"><br>&nbsp;</div><div class=\"gmail_quote\">forwarded</div>";
        assert_eq!(split_html_quote(html), (html.to_owned(), None));
        // A picture is an answer as well.
        let html = "<img src=\"cid:a\"><div class=\"gmail_quote\">old</div>";
        assert!(split_html_quote(html).1.is_some());
    }

    #[test]
    fn html_quote_returns_input_without_quote_containers() {
        let html = "<p>Just a message</p><p>with two paragraphs</p>";
        let (visible, quoted) = split_html_quote(html);
        assert_eq!(visible, html);
        assert_eq!(quoted, None);
    }

    #[test]
    fn own_words_keep_answers_between_quotes() {
        let own = |text| own_words(Some(text), None);
        assert_eq!(
            own("Hi,\n\nOn Mon, Anna wrote:\n> 500 pieces?\nYes.\n> Blue?\nNo, red."),
            "Hi,\n\nYes.\nNo, red."
        );
        assert_eq!(
            own("Passt.\n\nVon: Anna Berg\nBetreff: Angebot\n\nKaufen wir?"),
            "Passt."
        );
        // Nothing but a quote is better than nothing.
        assert_eq!(own("> only this"), "> only this");
        let html = "<p>Fine.</p><blockquote type=\"cite\">Shall we?</blockquote>";
        assert_eq!(own_words(None, Some(html)), "Fine.");
        assert_eq!(own_words(Some(" "), Some("<p>Hello</p>")), "Hello");
        assert_eq!(own_words(None, None), "");
    }

    #[test]
    fn html_quote_survives_malformed_and_deep_markup() {
        // Unclosed tags: the parser recovers, the split still works.
        let html = "<div>visible<div class=\"gmail_quote\">quoted";
        let (visible, quoted) = split_html_quote(html);
        assert!(visible.contains("visible"), "visible: {visible}");
        assert!(quoted.is_some());

        // Adversarially deep nesting must not overflow the stack.
        let mut deep = String::from("<div>visible</div>");
        for _ in 0..600 {
            deep = format!("<div>{deep}</div>");
        }
        deep.push_str("<div class=\"gmail_quote\">quoted</div>");
        let (visible, _) = split_html_quote(&deep);
        assert!(!visible.is_empty());
    }
}
