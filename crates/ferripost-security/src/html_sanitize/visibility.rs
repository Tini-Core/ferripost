//! Which elements of a mail nobody can see, so that no picture loads for them.
//!
//! A mail can make a picture tiny or hidden in many ways: attributes, its own
//! style, a style sheet, or an element around it. This looks at all of them
//! before anything is changed.
//!
//! It can't be complete. A sender can always use a picture of normal size, and
//! that one waits for the user as every other.

use std::collections::HashMap;
use std::rc::Rc;

use cssparser::Parser;
use markup5ever_rcdom::{Handle, Node, NodeData};

use super::css::declarations;
use super::length::{attribute_length, css_length};
use super::sheet::{Sheet, Subject, VIEWS};
use super::{ImageSize, MAX_DOM_DEPTH, style_rules};

/// What is at most this large can't be seen.
const TINY: f64 = 2.0;
/// Farther than this to the left or top, nothing is in view.
const FAR_AWAY: f64 = -900.0;

/// The size of the elements that are not normal.
#[derive(Default)]
pub(super) struct Looks {
    sizes: HashMap<*const Node, ImageSize>,
    sheet_has_pictures: bool,
    /// The mail made too much work, so that not all elements were looked at.
    incomplete: bool,
}

impl Looks {
    pub(super) fn of(document: &Handle) -> Self {
        let mut sheets = Vec::new();
        collect_sheets(document, &mut sheets, 0);
        let sheet = Sheet::read(&sheets, is_wanted);
        let mut looks = Self {
            // An escape may spell the name of the function.
            sheet_has_pictures: sheets
                .iter()
                .any(|css| css.contains('\\') || css.to_ascii_lowercase().contains("url")),
            ..Default::default()
        };
        looks.visit(document, &sheet, &mut Vec::new(), Default::default());
        looks.incomplete = !sheet.may_go_on(0);
        looks
    }

    pub(super) fn size(&self, node: &Handle) -> ImageSize {
        let found = self.sizes.get(&Rc::as_ptr(node)).copied();
        found.unwrap_or(if self.incomplete {
            ImageSize::Spacer
        } else {
            ImageSize::Normal
        })
    }

    pub(super) fn sheet_has_pictures(&self) -> bool {
        self.sheet_has_pictures
    }

    fn visit(
        &mut self,
        node: &Handle,
        sheet: &Sheet,
        path: &mut Vec<Subject>,
        around: [Hidden; VIEWS.len()],
    ) {
        // The sanitizer drops what is deeper.
        if path.len() > MAX_DOM_DEPTH || !sheet.may_go_on(1) {
            return;
        }
        let mut hidden = around;
        let subject = subject(node);
        let is_element = subject.is_some();
        path.extend(subject);
        if is_element {
            let mut size = ImageSize::Pixel;
            for (view, hidden) in hidden.iter_mut().enumerate() {
                let look = Look::of(path, sheet, view);
                hidden.enter(&look);
                size = size.min(if hidden.is_hidden() {
                    ImageSize::Pixel
                } else {
                    look.size(node, sheet)
                });
            }
            if size != ImageSize::Normal {
                self.sizes.insert(Rc::as_ptr(node), size);
            }
        }
        for child in node.children.borrow().iter() {
            self.visit(child, sheet, path, hidden);
        }
        if is_element {
            path.pop();
        }
    }
}

fn collect_sheets(node: &Handle, sheets: &mut Vec<String>, depth: usize) {
    if depth > MAX_DOM_DEPTH {
        return;
    }
    if let NodeData::Element { name, attrs, .. } = &node.data
        && name.local.eq_str_ignore_ascii_case("style")
    {
        sheets.push(style_rules(node, attrs));
        return;
    }
    for child in node.children.borrow().iter() {
        collect_sheets(child, sheets, depth + 1);
    }
}

fn subject(node: &Handle) -> Option<Subject> {
    let NodeData::Element { name, attrs, .. } = &node.data else {
        return None;
    };
    let attributes = attrs.borrow();
    Some(Subject {
        tag: name.local.to_ascii_lowercase().to_string(),
        attributes: attributes
            .iter()
            .map(|attr| {
                (
                    attr.name.local.to_ascii_lowercase().to_string(),
                    attr.value.to_string(),
                )
            })
            .collect(),
    })
}

/// Whether something around an element, or the element itself, hides it.
#[derive(Clone, Copy, Default)]
struct Hidden {
    for_good: bool,
    /// An element inside can be visible again.
    by_visibility: bool,
}

impl Hidden {
    fn enter(&mut self, look: &Look<'_>) {
        self.for_good |= look.hides_content();
        match look.get("visibility") {
            Some("hidden" | "collapse") => self.by_visibility = true,
            Some("visible") => self.by_visibility = false,
            _ => {}
        }
    }

    fn is_hidden(self) -> bool {
        self.for_good || self.by_visibility
    }
}

/// The names of both ways to write a size.
fn physical(name: &str) -> &str {
    match name {
        "inline-size" => "width",
        "block-size" => "height",
        "min-inline-size" => "min-width",
        "min-block-size" => "min-height",
        "max-inline-size" => "max-width",
        "max-block-size" => "max-height",
        name => name,
    }
}

fn is_wanted(name: &str) -> bool {
    name.starts_with("padding")
        || name.starts_with("overflow")
        || matches!(
            physical(name),
            "width"
                | "height"
                | "min-width"
                | "min-height"
                | "max-width"
                | "max-height"
                | "display"
                | "visibility"
                | "opacity"
                | "position"
                | "float"
                | "left"
                | "top"
                | "margin-left"
                | "margin-top"
                | "clip"
                | "clip-path"
                | "transform"
                | "scale"
        )
}

/// What applies to one element in one view.
struct Look<'a> {
    subject: &'a Subject,
    /// The value, and whether it is important.
    values: HashMap<String, (String, bool)>,
}

impl<'a> Look<'a> {
    fn of(path: &'a [Subject], sheet: &Sheet, view: usize) -> Self {
        // `path` ends with the element.
        let subject = &path[path.len() - 1];
        let own = subject.attribute("style").unwrap_or_default();
        let own = declarations(&mut Parser::new(own));
        let mut values: HashMap<String, (String, bool)> = HashMap::new();
        for declaration in sheet.declarations(path, view).into_iter().chain(&own) {
            let name = physical(&declaration.name);
            let is_weaker = values
                .get(name)
                .is_some_and(|(_, important)| *important && !declaration.important);
            if is_wanted(name) && !is_weaker {
                let value = (declaration.value.clone(), declaration.important);
                values.insert(name.to_owned(), value);
            }
        }
        Self { subject, values }
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(|(value, _)| value.as_str())
    }

    fn length(&self, name: &str) -> Option<f64> {
        css_length(self.get(name)?, !name.ends_with("height"))
    }

    /// The size in one direction, if it is known. A style counts more than the
    /// attribute, and the limits more than both.
    fn extent(&self, name: &str) -> Option<f64> {
        let attribute = || attribute_length(self.subject.attribute(name)?, name == "width");
        let wanted = self.length(name).or_else(attribute);
        let most = self.length(&format!("max-{name}"));
        let least = self.length(&format!("min-{name}"));
        let extent = match (wanted, most) {
            (Some(wanted), Some(most)) => Some(wanted.min(most)),
            // Without a size of its own, only a tiny limit says something.
            (None, most) => most.filter(|most| *most <= TINY),
            (wanted, None) => wanted,
        };
        match least {
            Some(least) => extent.map(|extent| extent.max(least)),
            None => extent,
        }
    }

    /// The element does not get a size of its own: it is as large as its
    /// content at least, or exactly.
    fn follows_content(&self) -> bool {
        let is_block = self
            .get("display")
            .is_some_and(|display| display != "inline")
            || self.get("position").is_some_and(|it| it == "absolute")
            || self.get("float").is_some_and(|float| float != "none");
        match self.subject.tag.as_str() {
            "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" => true,
            "a" | "b" | "em" | "font" | "i" | "small" | "span" | "strong" | "u" => !is_block,
            _ => false,
        }
    }

    fn hides_content(&self) -> bool {
        let display = self.get("display");
        if display == Some("none")
            || display.is_none() && self.subject.attribute("hidden").is_some()
        {
            return true;
        }
        let is_transparent = self.get("opacity").is_some_and(|opacity| {
            let number = opacity.strip_suffix('%').unwrap_or(opacity);
            let limit = if number.len() < opacity.len() {
                1.0
            } else {
                0.01
            };
            number.trim().parse().is_ok_and(|value: f64| value <= limit)
        });
        let is_placed = matches!(self.get("position"), Some("absolute" | "relative"));
        let is_far = |name| self.length(name).is_some_and(|at| at <= FAR_AWAY);
        let is_away = is_placed && (is_far("left") || is_far("top"))
            || is_far("margin-left")
            || is_far("margin-top");
        is_transparent || is_away || self.is_cut_off()
    }

    /// Nothing is left of the element, or of what is in it.
    fn is_cut_off(&self) -> bool {
        let compact = |name| {
            let value = self.get(name).unwrap_or_default();
            value.replace(char::is_whitespace, "").replace("px", "")
        };
        let shrinks = compact("transform");
        if [
            "scale(0)",
            "scale(0,",
            "scalex(0)",
            "scaley(0)",
            "scale3d(0,",
        ]
        .iter()
        .any(|nothing| shrinks.contains(nothing))
            || compact("scale") == "0"
        {
            return true;
        }
        // The common ways to hide a text from the eye only.
        if self.get("position") == Some("absolute")
            && matches!(
                compact("clip").as_str(),
                "rect(0,0,0,0)" | "rect(1,1,1,1)" | "rect(0000)" | "rect(1111)"
            )
            || matches!(
                compact("clip-path").as_str(),
                "inset(50%)" | "inset(100%)" | "circle(0)"
            )
        {
            return true;
        }
        let cuts = ["overflow", "overflow-x", "overflow-y"].iter().any(|name| {
            self.get(name)
                .is_some_and(|value| value.contains("hidden") || value.contains("clip"))
        });
        cuts && !self.follows_content() && !self.has_padding() && {
            let is_tiny = |name| self.extent(name).is_some_and(|extent| extent <= TINY);
            is_tiny("width") || is_tiny("height")
        }
    }

    /// Padding has a background, too. With a share of the width it gives a box
    /// without height a fixed shape.
    fn has_padding(&self) -> bool {
        self.values.iter().any(|(name, (value, _))| {
            name.starts_with("padding")
                && value
                    .split_whitespace()
                    .any(|side| css_length(side, true).is_none_or(|side| side > TINY))
        })
    }

    /// Tells tracking pixels and spacers from images to look at.
    fn size(&self, node: &Handle, sheet: &Sheet) -> ImageSize {
        let (width, height) = (self.extent("width"), self.extent("height"));
        let is_tiny = |extent: Option<f64>| extent.is_some_and(|extent| extent <= TINY);
        let is_seen = |extent: Option<f64>| extent.is_some_and(|extent| extent > TINY);
        if !is_tiny(width) && !is_tiny(height) {
            return ImageSize::Normal;
        }
        if matches!(self.subject.tag.as_str(), "html" | "body") || self.has_padding() {
            return ImageSize::Normal;
        }
        if self.subject.tag != "img" {
            return if self.follows_content() && has_content(node, sheet) {
                ImageSize::Normal
            } else {
                ImageSize::Spacer
            };
        }
        let is_line =
            |thin: Option<f64>, long| thin.is_some_and(|thin| thin > 0.0) && is_seen(long);
        if is_line(width, height) || is_line(height, width) {
            ImageSize::Spacer
        } else {
            ImageSize::Pixel
        }
    }
}

/// Whether there is anything in an element that gives it a size.
fn has_content(node: &Handle, sheet: &Sheet) -> bool {
    let mut open = vec![node.clone()];
    while let Some(node) = open.pop() {
        if !sheet.may_go_on(1) {
            return false;
        }
        match &node.data {
            NodeData::Text { contents } if !contents.borrow().trim().is_empty() => return true,
            NodeData::Element { name, .. } if name.local.eq_str_ignore_ascii_case("img") => {
                return true;
            }
            _ => open.extend(node.children.borrow().iter().cloned()),
        }
    }
    false
}

#[cfg(test)]
#[path = "visibility_tests.rs"]
mod tests;
