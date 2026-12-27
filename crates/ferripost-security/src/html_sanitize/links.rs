//! The texts of the links in a mail, as the reader sees them.

use markup5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};

use super::{attr_value, css};

/// The texts of all links whose target `leads_there`, however many links the
/// mail has. A link with hidden parts gives two texts, one without them.
/// Pictures count with the text that stands in for them.
pub fn link_texts(html: &str, leads_there: impl Fn(&str) -> bool) -> Vec<String> {
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
    let mut texts = Vec::new();
    let mut open = vec![dom.document.clone()];
    while let Some(node) = open.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data
            && matches!(name.local.as_ref(), "a" | "area")
            && attr_value(attrs, "href").is_some_and(|href| leads_there(&href))
        {
            let (all, visible) = (text_of(&node, false), text_of(&node, true));
            if visible != all {
                texts.push(visible);
            }
            texts.push(all);
        }
        open.extend(node.children.borrow().iter().cloned());
    }
    texts
}

fn text_of(link: &Handle, only_visible: bool) -> String {
    let mut text = String::new();
    let mut open = vec![link.clone()];
    while let Some(node) = open.pop() {
        match &node.data {
            NodeData::Text { contents } => text.push_str(&contents.borrow()),
            NodeData::Element { name, attrs, .. } => {
                let style = attr_value(attrs, "style").unwrap_or_default();
                let is = |name, value| css::property(&style, name).as_deref() == Some(value);
                if only_visible
                    && (attr_value(attrs, "hidden").is_some()
                        || is("display", "none")
                        || is("visibility", "hidden")
                        || is("font-size", "0")
                        || is("font-size", "0px"))
                {
                    continue;
                }
                if matches!(name.local.as_ref(), "img" | "area") {
                    text.push_str(&attr_value(attrs, "alt").unwrap_or_default());
                }
            }
            _ => {}
        }
        open.extend(node.children.borrow().iter().rev().cloned());
    }
    // As a browser joins it: tags leave no gap to hide behind.
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
