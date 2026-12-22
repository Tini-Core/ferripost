//! The safe HTML form of the rich-text document
//!
//! [`RichDocument::to_safe_html`] emits ONLY the minimal safe HTML subset
//! (`<p>`, `<br>`, `<b>`, `<i>`, `<u>`, `<a href="…">`,
//! `<span style="font-size:…">`) with proper HTML escaping and
//! `https://`/`mailto:` link scheme enforcement — `javascript:` and every
//! other scheme is rejected. [`RichDocument::from_draft`] reads the same subset
//! back from a saved draft and keeps nothing else. The send
//! path additionally runs the result fail-closed through
//! `ferripost_security::MailHtmlSanitizer` (see [`super::outgoing`]).

use markup5ever::tendril::TendrilSink as _;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use super::rich_document::{FontSizeStep, Format, RichDocument, TextRun};

/// Escapes text for safe HTML emission.
pub fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            _ => out.push(c),
        }
    }
    out
}

/// Validates a link target for the safe HTML subset: only `https://` and
/// `mailto:` survive; `javascript:`, `data:`, `http:` and relative references
/// are rejected (ref: `ToastInvalidLink`).
pub fn safe_href(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_control() || c == '"' || c == '\'' || c == '<' || c == '>')
    {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if lower.starts_with("https://") || lower.starts_with("mailto:") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

impl RichDocument {
    /// Serializes to the minimal safe HTML subset. Paragraphs are `<p>`
    /// blocks (empty ones `<p><br></p>`); formatting nests as
    /// `<a><span><b><i><u>text</u></i></b></span></a>`. Link targets that fail
    /// [`safe_href`] are dropped (the text stays, unlinked).
    pub fn to_safe_html(&self) -> String {
        let mut html = String::new();
        for paragraph in self.paragraph_runs() {
            if paragraph.is_empty() {
                html.push_str("<p><br></p>");
                continue;
            }
            html.push_str("<p>");
            for run in paragraph {
                html.push_str(&run_to_html(&run));
            }
            html.push_str("</p>");
        }
        html
    }

    /// The document split into paragraphs of runs at each `\n`.
    pub fn paragraph_runs(&self) -> Vec<Vec<TextRun>> {
        let mut paragraphs: Vec<Vec<TextRun>> = vec![Vec::new()];
        for run in self.runs() {
            let mut rest = run.text.as_str();
            loop {
                match rest.find('\n') {
                    Some(index) => {
                        let (head, tail) = rest.split_at(index);
                        if !head.is_empty()
                            && let Some(last) = paragraphs.last_mut()
                        {
                            last.push(TextRun {
                                text: head.to_owned(),
                                ..run.clone()
                            });
                        }
                        paragraphs.push(Vec::new());
                        rest = &tail[1..];
                    }
                    None => {
                        if !rest.is_empty()
                            && let Some(last) = paragraphs.last_mut()
                        {
                            last.push(TextRun {
                                text: rest.to_owned(),
                                ..run.clone()
                            });
                        }
                        break;
                    }
                }
            }
        }
        paragraphs
    }
}

impl RichDocument {
    /// Reopens a saved draft with its formatting. The plain text decides what
    /// the draft says: when the HTML reads differently (an older draft, or one
    /// another program wrote) the formatting is left out.
    pub fn from_draft(text: &str, html: &str) -> Self {
        let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
        let mut reader = DraftReader::default();
        reader.read(&dom.document, &Format::default(), 0);
        if reader.doc.to_plain_text() != text {
            return Self::from_plain_text(text);
        }
        reader.doc
    }
}

/// Deeper nesting than the composer ever writes is not read.
const MAX_DRAFT_DEPTH: usize = 32;

/// Rebuilds a document from the HTML that [`RichDocument::to_safe_html`] wrote.
#[derive(Default)]
struct DraftReader {
    doc: RichDocument,
    has_paragraph: bool,
}

impl DraftReader {
    fn read(&mut self, node: &Handle, format: &Format, depth: usize) {
        if depth > MAX_DRAFT_DEPTH {
            return;
        }
        let mut format = format.clone();
        match &node.data {
            NodeData::Text { contents } => {
                self.doc.append(&contents.borrow(), &format);
                return;
            }
            NodeData::Element { name, attrs, .. } => {
                let attr = |wanted: &str| {
                    attrs
                        .borrow()
                        .iter()
                        .find(|attr| &*attr.name.local == wanted)
                        .map(|attr| attr.value.to_string())
                };
                match &*name.local {
                    "p" => {
                        if self.has_paragraph {
                            self.doc.append("\n", &Format::default());
                        }
                        self.has_paragraph = true;
                    }
                    "b" => format.bold = true,
                    "i" => format.italic = true,
                    "u" => format.underline = true,
                    "a" => format.link = attr("href").as_deref().and_then(safe_href),
                    "span" => {
                        format.size = match attr("style").as_deref() {
                            Some("font-size:small") => FontSizeStep::Small,
                            Some("font-size:large") => FontSizeStep::Large,
                            _ => format.size,
                        };
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        for child in node.children.borrow().iter() {
            self.read(child, &format, depth + 1);
        }
    }
}

fn run_to_html(run: &TextRun) -> String {
    let mut open: Vec<&'static str> = Vec::new();
    let mut html = String::new();
    if let Some(href) = run.link.as_deref().and_then(safe_href) {
        html.push_str("<a href=\"");
        html.push_str(&escape_html(&href));
        html.push_str("\">");
        open.push("</a>");
    }
    if let Some(keyword) = run.size.css_keyword() {
        html.push_str("<span style=\"font-size:");
        html.push_str(keyword);
        html.push_str("\">");
        open.push("</span>");
    }
    if run.bold {
        html.push_str("<b>");
        open.push("</b>");
    }
    if run.italic {
        html.push_str("<i>");
        open.push("</i>");
    }
    if run.underline {
        html.push_str("<u>");
        open.push("</u>");
    }
    html.push_str(&escape_html(&run.text));
    for close in open.iter().rev() {
        html.push_str(close);
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_draft_keeps_its_formatting() {
        let text = "Hello <World> & co\n\nsee  the page\nbye";
        let mut doc = RichDocument::from_plain_text(text);
        doc.select(0..5);
        doc.toggle_bold();
        doc.select(3..9);
        doc.toggle_underline();
        doc.set_size(FontSizeStep::Large);
        doc.select(24..33);
        doc.set_link(Some("https://example.org/?a=1&b=2"));
        let html = doc.to_safe_html();

        let mut restored = RichDocument::from_draft(text, &html);
        assert_eq!(restored.to_plain_text(), text);
        assert_eq!(restored.runs(), doc.runs());
        assert_eq!(restored.to_safe_html(), html);
        restored.undo();
        assert_eq!(restored.to_plain_text(), text, "loading is no undo step");
    }

    #[test]
    fn a_draft_whose_html_differs_falls_back_to_its_text() {
        let doc = RichDocument::from_draft("mine", "<p><b>other</b></p>");
        assert_eq!(doc.to_safe_html(), "<p>mine</p>");
        assert_eq!(RichDocument::from_draft("mine", "").to_plain_text(), "mine");
        assert!(RichDocument::from_draft("", "<p><br></p>").is_empty());
        let link = RichDocument::from_draft("x", "<p><a href=\"javascript:1\">x</a></p>");
        assert_eq!(link.to_safe_html(), "<p>x</p>");
    }

    #[test]
    fn formatting_and_html_serialization() {
        let mut doc = RichDocument::from_plain_text("Hello World");
        doc.select(0..5);
        doc.toggle_bold();
        doc.select(6..11);
        doc.toggle_italic();
        doc.set_size(FontSizeStep::Large);
        assert_eq!(
            doc.to_safe_html(),
            "<p><b>Hello</b> <span style=\"font-size:large\"><i>World</i></span></p>"
        );
        let runs = doc.runs();
        assert_eq!(runs.len(), 3);
        assert!(runs[0].bold);
        assert!(runs[2].italic);
        assert_eq!(runs[2].size, FontSizeStep::Large);
    }

    #[test]
    fn underline_and_link_emit_safe_subset() {
        let mut doc = RichDocument::from_plain_text("Ferripost");
        doc.select(0..9);
        doc.toggle_underline();
        doc.set_link(Some("https://ferripost.example"));
        assert_eq!(
            doc.to_safe_html(),
            "<p><a href=\"https://ferripost.example\"><u>Ferripost</u></a></p>"
        );
        doc.set_link(Some("mailto:ferris@ferripost.example"));
        assert_eq!(
            doc.to_safe_html(),
            "<p><a href=\"mailto:ferris@ferripost.example\"><u>Ferripost</u></a></p>"
        );
    }

    #[test]
    fn javascript_link_is_rejected() {
        assert_eq!(safe_href("javascript:alert(1)"), None);
        assert_eq!(safe_href("JaVaScRiPt:alert(1)"), None);
        assert_eq!(safe_href("data:text/html,<script>"), None);
        assert_eq!(safe_href("http://insecure.example"), None);
        assert_eq!(safe_href("/relative/path"), None);
        assert_eq!(safe_href("  "), None);
        assert_eq!(
            safe_href("https://ferripost.example/a?b=1&c=2"),
            Some("https://ferripost.example/a?b=1&c=2".to_owned())
        );
        let mut doc = RichDocument::from_plain_text("click");
        doc.select(0..5);
        doc.set_link(Some("javascript:alert(1)"));
        assert_eq!(doc.to_safe_html(), "<p>click</p>");
        assert_eq!(doc.runs()[0].link, None);
    }

    #[test]
    fn html_escaping_is_safe() {
        let doc = RichDocument::from_plain_text("<script>alert(\"x\")</script> & 'y'");
        assert_eq!(
            doc.to_safe_html(),
            "<p>&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#039;y&#039;</p>"
        );
        assert_eq!(escape_html("<b>&\"'"), "&lt;b&gt;&amp;&quot;&#039;");
    }

    #[test]
    fn paragraphs_and_plain_text() {
        let doc = RichDocument::from_plain_text("one\n\nthree");
        assert_eq!(doc.to_safe_html(), "<p>one</p><p><br></p><p>three</p>");
        assert_eq!(doc.to_plain_text(), "one\n\nthree");
        assert_eq!(doc.paragraph_runs().len(), 3);
    }
}
