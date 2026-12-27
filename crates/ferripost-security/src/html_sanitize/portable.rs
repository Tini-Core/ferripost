//! HTML that goes into a mail of the user, such as an own signature.
//!
//! It is cleaned like any mail. In addition it has to look the same after it
//! was sent: many mail programs drop style sheets, so their rules move into the
//! elements, and what the recipient could not load is left out.

use std::cell::RefCell;
use std::collections::HashMap;

use ferripost_core::AppError;
use markup5ever::{Attribute, QualName, ns};
use markup5ever_rcdom::{Handle, NodeData};

use super::{
    InlineImage, MailHtmlSanitizer, SanitizeOptions, attr_value, clean_body, css, escape,
    inner_html, is_remote,
};

/// Clean HTML without a document around it, and what became of its images.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortableHtml {
    pub html: String,
    /// The same as plain text, with its lines.
    pub text: String,
    /// Images that recipients load from a server.
    pub remote_images: usize,
    /// Images that were left out because they are not in the HTML.
    pub missing_images: usize,
}

impl MailHtmlSanitizer {
    /// Cleans `html` for sending. `images` holds what its `cid:` addresses name.
    pub fn portable(
        &self,
        html: &str,
        images: HashMap<String, InlineImage>,
    ) -> Result<PortableHtml, AppError> {
        let options = SanitizeOptions {
            remote_images_allowed: true,
            inline_cid_images: images,
        };
        // The document keeps the tree below `body` alive.
        let (_document, body, counters) = clean_body(html, &options)?;
        let rules = rules(&counters.style_sheet);
        let mut result = PortableHtml::default();
        apply(&body, &rules, &mut result);

        let mut text = Text::default();
        text.read(&body);
        result.text = text.finish();
        result.html = inner_html(&body)?.trim().to_owned();
        let NodeData::Element { attrs, .. } = &body.data else {
            return Err(AppError::InvalidInput);
        };
        if let Some(style) = attr_value(attrs, "style").filter(|_| !result.html.is_empty()) {
            result.html = format!("<div style=\"{}\">{}</div>", escape(&style), result.html);
        }
        Ok(result)
    }
}

/// A selector for one element, such as `p.name` or `#logo`.
struct Selector {
    tag: Option<String>,
    classes: Vec<String>,
    id: Option<String>,
}

impl Selector {
    /// `None` for selectors that look at more than one element.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        // Every link in a mail is one that was not visited yet.
        let text = text.strip_suffix(":link").unwrap_or(text);
        let known = |c: char| c.is_alphanumeric() || "-_.#*".contains(c);
        if text.is_empty() || !text.chars().all(known) {
            return None;
        }
        let mut selector = Self {
            tag: None,
            classes: Vec::new(),
            id: None,
        };
        let mut rest = text;
        while let Some(kind) = rest.chars().next() {
            let marked = matches!(kind, '.' | '#');
            let name = if marked { &rest[1..] } else { rest };
            let end = name.find(['.', '#']).unwrap_or(name.len());
            let (name, after) = name.split_at(end);
            match kind {
                _ if name.is_empty() => return None,
                '.' => selector.classes.push(name.to_owned()),
                '#' => selector.id = Some(name.to_owned()),
                _ if name == "*" => {}
                _ => selector.tag = Some(name.to_ascii_lowercase()),
            }
            rest = after;
        }
        Some(selector)
    }

    /// How much the selector counts against others.
    fn weight(&self) -> (usize, usize, usize) {
        (
            usize::from(self.id.is_some()),
            self.classes.len(),
            usize::from(self.tag.is_some()),
        )
    }

    fn matches(&self, tag: &str, classes: &str, id: &str) -> bool {
        self.tag.as_deref().is_none_or(|wanted| wanted == tag)
            && self.id.as_deref().is_none_or(|wanted| wanted == id)
            && self
                .classes
                .iter()
                .all(|wanted| classes.split_whitespace().any(|class| class == wanted))
    }
}

/// The rules of a style sheet, the weakest first.
fn rules(style_sheet: &str) -> Vec<(Selector, String)> {
    let mut rules: Vec<(Selector, String)> = css::plain_rules(style_sheet)
        .into_iter()
        .flat_map(|(selectors, declarations)| {
            selectors
                .split(',')
                .filter_map(Selector::parse)
                .map(|selector| (selector, declarations.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    rules.sort_by_key(|(selector, _)| selector.weight());
    rules
}

/// Writes the rules into the elements and drops images without a picture. The
/// tree is at most as deep as the sanitizer leaves it.
fn apply(node: &Handle, rules: &[(Selector, String)], result: &mut PortableHtml) {
    if let NodeData::Element { name, attrs, .. } = &node.data {
        inline_rules(name.local.as_ref(), attrs, rules);
    }
    node.children.borrow_mut().retain(|child| {
        let NodeData::Element { name, attrs, .. } = &child.data else {
            return true;
        };
        if &*name.local != "img" {
            return true;
        }
        match attr_value(attrs, "src") {
            Some(src) => {
                result.remote_images += usize::from(is_remote(&src));
                true
            }
            None => {
                result.missing_images += 1;
                false
            }
        }
    });
    for child in node.children.borrow().iter() {
        apply(child, rules, result);
    }
}

fn inline_rules(tag: &str, attrs: &RefCell<Vec<Attribute>>, rules: &[(Selector, String)]) {
    let value = |name| attr_value(attrs, name).unwrap_or_default();
    let (classes, id, own) = (value("class"), value("id"), value("style"));
    let mut style: Vec<&str> = rules
        .iter()
        .filter(|(selector, _)| selector.matches(tag, &classes, &id))
        .map(|(_, declarations)| declarations.as_str())
        .collect();
    style.push(&own);
    style.retain(|part| !part.is_empty());
    let style = style.join("; ");
    let mut attrs = attrs.borrow_mut();
    // Without the style sheet these names have no use.
    attrs.retain(|attr| !matches!(attr.name.local.as_ref(), "class" | "style"));
    if !style.is_empty() {
        attrs.push(Attribute {
            name: QualName::new(None, ns!(), "style".into()),
            value: style.into(),
        });
    }
}

/// Collects the words of a tree, with a new line where a reader sees one.
#[derive(Default)]
struct Text {
    lines: Vec<String>,
    line: String,
}

impl Text {
    fn read(&mut self, node: &Handle) {
        let tag = match &node.data {
            NodeData::Text { contents } => {
                self.line.push_str(&contents.borrow().replace('\n', " "));
                return;
            }
            NodeData::Element { name, .. } => name.local.as_ref(),
            _ => "",
        };
        let block = matches!(
            tag,
            "p" | "div" | "table" | "tr" | "ul" | "ol" | "li" | "hr" | "center" | "blockquote"
        ) || matches!(tag.as_bytes(), [b'h', b'1'..=b'6']);
        if block || tag == "br" {
            self.end_line();
        }
        for child in node.children.borrow().iter() {
            self.read(child);
        }
        if block {
            self.end_line();
        } else if tag == "td" {
            self.line.push(' ');
        }
    }

    fn end_line(&mut self) {
        let line = self.line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() {
            self.lines.push(line);
        }
        self.line.clear();
    }

    fn finish(mut self) -> String {
        self.end_line();
        self.lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    fn portable(html: &str) -> PortableHtml {
        let logo = InlineImage {
            mime_type: "image/png".to_owned(),
            bytes: PNG.to_vec(),
        };
        MailHtmlSanitizer::new()
            .portable(html, HashMap::from([("logo".to_owned(), logo)]))
            .expect("portable")
    }

    #[test]
    fn rules_of_a_style_sheet_move_into_the_elements() {
        let out = portable(
            "<html><head><style>
               p.name, .loud { color: red; font-weight: bold }
               p { color: blue; margin: 0 }
               #top { font-size: 20px }
               a:link { color: green }
               div p { color: pink }
               p:hover { color: pink }
               @media print { p { color: pink } }
             </style></head><body style=\"font-family: Arial\">
             <p class=\"name\" style=\"font-size: 9px\">Ada</p><p id=top>x</p>
             <a href=\"https://a.example\">y</a></body></html>",
        );
        assert!(
            out.html.starts_with("<div style=\"font-family:Arial\">"),
            "{}",
            out.html
        );
        let name = "<p style=\"color:blue; margin:0; color:red; font-weight:bold; font-size:9px\">";
        for part in [name, "margin:0; font-size:20px", "color:green"] {
            assert!(out.html.contains(part), "{part} is missing in {}", out.html);
        }
        for part in ["pink", "class", "<style"] {
            assert!(!out.html.contains(part), "{part} is in {}", out.html);
        }
    }

    #[test]
    fn nothing_active_is_left() {
        let out = portable(
            "<style>p{background:url(javascript:x)} b{color:red}</style><p onclick=x>a</p><b>c</b>
             <script>alert(1)</script><a href=\"javascript:x\">b</a>\
             <img src=\"https://t.example/p.gif\" width=1 height=1>",
        );
        for part in ["javascript", "script", "onclick", "t.example"] {
            assert!(!out.html.contains(part), "{part} is in {}", out.html);
        }
        assert_eq!(out.remote_images, 0, "a tracking pixel is no image");
    }

    #[test]
    fn a_tracking_pixel_sized_by_the_style_sheet_is_left_out() {
        let out = portable(
            "<style>.t{width:1px;height:1px}</style><p>a</p>\
             <img class=t src=\"https://t.example/p.gif\">",
        );
        assert!(!out.html.contains("t.example"), "{}", out.html);
        assert_eq!(out.remote_images, 0);
    }

    #[test]
    fn images_are_kept_counted_or_left_out() {
        let out = portable(
            "<img src=\"cid:logo\"><img src=\"http://a.example/b.png\">\
             <img src=\"file:///Users/ada/logo.png\"><img src=\"cid:gone\"><img src=\"logo.png\">",
        );
        assert_eq!((out.remote_images, out.missing_images), (1, 3));
        assert_eq!(out.html.matches("<img").count(), 2);
        assert!(out.html.contains("data:image/png;base64,"));
        assert!(out.html.contains("https://a.example/b.png"));
    }

    #[test]
    fn the_text_has_the_lines_that_a_reader_sees() {
        let out = portable(
            "<table><tr><td><b>Ada</b>\n  Lovelace</td><td>Analyst</td></tr></table>
             <p>Engine &amp; Co<br>London&nbsp;1</p><div></div><h3>Bye</h3>",
        );
        assert_eq!(out.text, "Ada Lovelace Analyst\nEngine & Co\nLondon 1\nBye");
        assert_eq!(portable("  <p> </p>").text, "");
    }
}
