//! Which rules of the mail's style sheets apply to an element, as far as its
//! size and visibility depend on them.
//!
//! It knows tags, classes, ids, attributes and the two common combinators.
//! Rules with anything else are left out: they mostly change the look later,
//! such as under the mouse.

use std::cell::Cell;
use std::collections::HashMap;

use cssparser::{
    AtRuleParser, CowRcStr, ParseError, Parser, ParserState, QualifiedRuleParser, StyleSheetParser,
    Token,
};

use super::css::{Declaration, declarations};
use super::length::css_length;

/// The widths for which rules are looked up: a narrow and a wide window. Many
/// mails have pictures for only one of them.
pub(super) const VIEWS: [f64; 2] = [375.0, 900.0];

const MAX_NESTING: usize = 16;
/// Comparisons per mail. No real newsletter comes near.
const MAX_WORK: usize = 30_000_000;

/// The parts of an element that selectors look at.
pub(super) struct Subject {
    pub(super) tag: String,
    pub(super) attributes: Vec<(String, String)>,
}

impl Subject {
    pub(super) fn attribute(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(found, _)| found == name)?;
        Some(&found.1)
    }

    fn classes(&self) -> impl Iterator<Item = &str> {
        self.attribute("class")
            .unwrap_or_default()
            .split_ascii_whitespace()
    }
}

/// One of the conditions between two combinators, as `td.a[width]`.
#[derive(Default)]
struct Compound {
    tag: Option<String>,
    ids: Vec<String>,
    classes: Vec<String>,
    attributes: Vec<(String, Test)>,
}

enum Test {
    Exists,
    Is(String),
    StartsWith(String),
    EndsWith(String),
    Contains(String),
    HasWord(String),
    IsLanguage(String),
}

impl Compound {
    fn matches(&self, subject: &Subject) -> bool {
        // Old layouts ignore the case of names, so it never counts here.
        self.tag.as_ref().is_none_or(|tag| *tag == subject.tag)
            && self.ids.iter().all(|id| {
                subject
                    .attribute("id")
                    .is_some_and(|found| found.eq_ignore_ascii_case(id))
            })
            && self.classes.iter().all(|class| {
                subject
                    .classes()
                    .any(|found| found.eq_ignore_ascii_case(class))
            })
            && self.attributes.iter().all(|(name, test)| {
                subject.attribute(name).is_some_and(|value| match test {
                    Test::Exists => true,
                    Test::Is(wanted) => value.eq_ignore_ascii_case(wanted),
                    Test::StartsWith(start) => !start.is_empty() && value.starts_with(start),
                    Test::EndsWith(end) => !end.is_empty() && value.ends_with(end),
                    Test::Contains(part) => !part.is_empty() && value.contains(part),
                    Test::HasWord(word) => value.split_ascii_whitespace().any(|w| w == word),
                    Test::IsLanguage(start) => value
                        .strip_prefix(start.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-')),
                })
            })
    }

    /// The narrowest list of rules that this one belongs to.
    fn key(&self) -> String {
        if let Some(id) = self.ids.first() {
            format!("#{}", id.to_ascii_lowercase())
        } else if let Some(class) = self.classes.first() {
            format!(".{}", class.to_ascii_lowercase())
        } else {
            self.tag.clone().unwrap_or_else(|| "*".to_owned())
        }
    }
}

struct Selector {
    /// From right to left. The flag says that the next one must be the parent
    /// and not just around it.
    parts: Vec<(Compound, bool)>,
}

impl Selector {
    fn specificity(&self) -> (usize, usize, usize) {
        self.parts
            .iter()
            .fold((0, 0, 0), |(ids, classes, tags), (part, _)| {
                (
                    ids + part.ids.len(),
                    classes + part.classes.len() + part.attributes.len(),
                    tags + usize::from(part.tag.is_some()),
                )
            })
    }
}

struct Rule {
    selector: Selector,
    /// Whether it applies in each of the [`VIEWS`].
    applies: [bool; VIEWS.len()],
    block: usize,
}

/// The rules of all style sheets of a mail.
#[derive(Default)]
pub(super) struct Sheet {
    rules: Vec<Rule>,
    blocks: Vec<Vec<Declaration>>,
    index: HashMap<String, Vec<usize>>,
    work: Cell<usize>,
}

impl Sheet {
    /// Reads the rules that have a declaration `wanted`. Each sheet is read on
    /// its own, so that a broken one does not spoil the next.
    pub(super) fn read(sheets: &[String], wanted: fn(&str) -> bool) -> Self {
        let mut sheet = Self::default();
        let mut reader = Reader {
            sheet: &mut sheet,
            wanted,
            applies: [true; VIEWS.len()],
            depth: 0,
        };
        for css in sheets {
            StyleSheetParser::new(&mut Parser::new(css), &mut reader).for_each(drop);
        }
        for (at, rule) in sheet.rules.iter().enumerate() {
            let key = rule.selector.parts.first().map(|(part, _)| part.key());
            sheet
                .index
                .entry(key.unwrap_or_default())
                .or_default()
                .push(at);
        }
        sheet
    }

    /// Counts work that a mail causes. `false` once it is too much.
    pub(super) fn may_go_on(&self, work: usize) -> bool {
        self.work.set(self.work.get().saturating_add(work));
        self.work.get() <= MAX_WORK
    }

    /// The declarations for the last element of `path`, which begins with the
    /// outermost one. The weakest come first, without a look at `important`.
    pub(super) fn declarations(&self, path: &[Subject], view: usize) -> Vec<&Declaration> {
        let Some(subject) = path.last() else {
            return Vec::new();
        };
        let id = subject.attribute("id").map(|id| format!("#{id}"));
        let classes = subject.classes().map(|class| format!(".{class}"));
        let mut keys: Vec<String> = classes
            .chain(id)
            .chain([subject.tag.clone(), "*".to_owned()])
            .map(|key| key.to_ascii_lowercase())
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let mut found: Vec<_> = keys
            .iter()
            .filter_map(|key| self.index.get(key))
            .flatten()
            .filter_map(|&at| Some((at, self.rules.get(at)?)))
            .filter(|(_, rule)| rule.applies[view] && self.matches(&rule.selector.parts, path))
            .map(|(at, rule)| (rule.selector.specificity(), at, rule.block))
            .collect();
        found.sort_unstable();
        found
            .into_iter()
            .filter_map(|(.., block)| self.blocks.get(block))
            .flatten()
            .collect()
    }

    fn matches(&self, parts: &[(Compound, bool)], path: &[Subject]) -> bool {
        if !self.may_go_on(1) {
            return false;
        }
        let Some(((part, parent_next), rest)) = parts.split_first() else {
            return true;
        };
        let Some((subject, around)) = path.split_last() else {
            return false;
        };
        if !part.matches(subject) {
            return false;
        }
        if rest.is_empty() || *parent_next {
            return self.matches(rest, around);
        }
        (1..=around.len())
            .rev()
            .any(|end| self.matches(rest, &around[..end]))
    }
}

struct Reader<'a> {
    sheet: &'a mut Sheet,
    wanted: fn(&str) -> bool,
    applies: [bool; VIEWS.len()],
    depth: usize,
}

impl<'i> QualifiedRuleParser<'i> for Reader<'_> {
    type Prelude = Vec<Selector>;
    type QualifiedRule = ();
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<Vec<Selector>, ParseError<()>> {
        input
            .parse_comma_separated(|input| {
                let selector = selector(input);
                // An unknown one must not take the others with it.
                while input.next().is_ok() {}
                Ok(selector)
            })
            .map(|selectors| selectors.into_iter().flatten().collect())
    }

    fn parse_block(
        &mut self,
        selectors: Vec<Selector>,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<(), ParseError<()>> {
        let mut block = declarations(input);
        block.retain(|declaration| (self.wanted)(&declaration.name));
        if block.is_empty() {
            return Ok(());
        }
        let number = self.sheet.blocks.len();
        self.sheet.blocks.push(block);
        let rules = selectors.into_iter().map(|selector| Rule {
            selector,
            applies: self.applies,
            block: number,
        });
        self.sheet.rules.extend(rules);
        Ok(())
    }
}

impl<'i> AtRuleParser<'i> for Reader<'_> {
    type Prelude = [bool; VIEWS.len()];
    type AtRule = ();
    type Error = ();

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Self::Prelude, ParseError<()>> {
        let start = input.position();
        while input.next().is_ok() {}
        let condition = input.slice_from(start).to_ascii_lowercase();
        match name.to_ascii_lowercase().as_str() {
            "media" => Ok(VIEWS.map(|width| media_applies(&condition, width))),
            "supports" => Ok([true; VIEWS.len()]),
            _ => Err(ParseError::unexpected_token()),
        }
    }

    fn parse_block(
        &mut self,
        applies: Self::Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<(), ParseError<()>> {
        if self.depth >= MAX_NESTING {
            return Err(ParseError::unexpected_token());
        }
        let mut inner = Reader {
            sheet: &mut *self.sheet,
            wanted: self.wanted,
            applies: std::array::from_fn(|view| self.applies[view] && applies[view]),
            depth: self.depth + 1,
        };
        StyleSheetParser::new(input, &mut inner).for_each(drop);
        Ok(())
    }
}

/// Whether a media query holds on a screen of this width. What it asks besides
/// that counts as true.
fn media_applies(condition: &str, width: f64) -> bool {
    condition.split(',').any(|query| {
        let query = query.trim();
        let (negated, query) = match query.strip_prefix("not ") {
            Some(rest) => (true, rest),
            None => (false, query),
        };
        let kind = query.split('(').next().unwrap_or_default();
        let other_medium = kind.contains("print") || kind.contains("speech");
        let holds = !other_medium
            && query.split('(').skip(1).all(|feature| {
                let feature = feature.split(')').next().unwrap_or_default();
                let Some((name, value)) = feature.split_once(':') else {
                    return true;
                };
                let limit = css_length(value.trim(), true);
                match (name.trim(), limit) {
                    ("max-width" | "max-device-width", Some(limit)) => width <= limit,
                    ("min-width" | "min-device-width", Some(limit)) => width >= limit,
                    // The sheet around a mail is always light.
                    ("prefers-color-scheme", _) => value.trim() != "dark",
                    _ => true,
                }
            });
        holds != negated
    })
}

/// Reads one selector, or `None` if it has a part that is unknown here.
fn selector(input: &mut Parser<'_>) -> Option<Selector> {
    let mut parts: Vec<(Compound, bool)> = Vec::new();
    let mut part = Compound::default();
    let (mut is_empty, mut gap, mut parent) = (true, false, false);
    while let Ok(token) = input.next_including_whitespace().cloned() {
        match token {
            Token::WhiteSpace(_) => {
                gap = !is_empty;
                continue;
            }
            Token::Delim('>') if !is_empty && !parent => {
                (gap, parent) = (true, true);
                continue;
            }
            _ => {}
        }
        if gap {
            parts.push((std::mem::take(&mut part), false));
            (gap, is_empty) = (false, true);
        }
        if is_empty && let Some(last) = parts.last_mut() {
            last.1 = parent;
            parent = false;
        }
        match token {
            Token::Ident(tag) if is_empty => part.tag = Some(tag.to_ascii_lowercase()),
            Token::Delim('*') if is_empty => {}
            Token::IDHash(id) | Token::Hash(id) => part.ids.push(id.to_string()),
            Token::Delim('.') => match input.next_including_whitespace() {
                Ok(Token::Ident(class)) => part.classes.push(class.to_string()),
                _ => return None,
            },
            Token::SquareBracketBlock => {
                part.attributes
                    .push(input.parse_nested_block(attribute_test).ok()?);
            }
            _ => return None,
        }
        is_empty = false;
    }
    if is_empty || parent {
        return None;
    }
    parts.push((part, false));
    // Written from left to right, each with the combinator after it. Matching
    // starts at the right, so each takes the one before it.
    let after: Vec<bool> = parts.iter().map(|(_, parent)| *parent).collect();
    let parts = parts
        .into_iter()
        .enumerate()
        .map(|(at, (part, _))| (part, at > 0 && after[at - 1]))
        .rev()
        .collect();
    Some(Selector { parts })
}

fn attribute_test(input: &mut Parser<'_>) -> Result<(String, Test), ParseError<()>> {
    let name = input.expect_ident_cloned()?.to_ascii_lowercase();
    let Ok(operator) = input.next().cloned() else {
        return Ok((name, Test::Exists));
    };
    let value = input.expect_ident_or_string()?.to_string();
    // A letter for upper and lower case may follow.
    while input.next().is_ok() {}
    let test = match operator {
        Token::Delim('=') => Test::Is(value),
        Token::PrefixMatch => Test::StartsWith(value),
        Token::SuffixMatch => Test::EndsWith(value),
        Token::SubstringMatch => Test::Contains(value),
        Token::IncludeMatch => Test::HasWord(value),
        Token::DashMatch => Test::IsLanguage(value),
        _ => return Err(ParseError::unexpected_token()),
    };
    Ok((name, test))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value of `width` for `<div id=a class="b c"><p><img class=d src=x>`.
    fn width(css: &str, view: usize) -> Option<String> {
        let subject = |tag: &str, attributes: &[(&str, &str)]| Subject {
            tag: tag.to_owned(),
            attributes: attributes
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        };
        let path = [
            subject("div", &[("id", "a"), ("class", "b c")]),
            subject("p", &[]),
            subject("img", &[("class", "d"), ("src", "x.gif")]),
        ];
        let sheet = Sheet::read(&[css.to_owned()], |name| name == "width");
        let last = sheet.declarations(&path, view).last()?.value.clone();
        Some(last)
    }

    #[test]
    fn selectors_find_their_elements() {
        for selector in [
            "img",
            "*",
            ".d",
            "IMG.D",
            "#a img",
            "#a > p > img",
            "div.b.c p>img.d",
            "div img[src]",
            "img[src$='.gif']",
            "[src^=x][src*=\"g\"]",
            "h1, img",
            "a:hover, img",
        ] {
            assert!(
                width(&format!("{selector}{{width:1px}}"), 0).is_some(),
                "{selector}"
            );
        }
        for selector in [
            "p",
            "#a > img",
            ".b.x img",
            "img p",
            "img:hover",
            "img::before",
            "h1 + img",
            "img[src=y]",
            "> img",
            "img >",
        ] {
            assert_eq!(
                width(&format!("{selector}{{width:1px}}"), 0),
                None,
                "{selector}"
            );
        }
    }

    #[test]
    fn the_more_exact_rule_and_then_the_later_one_wins() {
        assert_eq!(
            width("#a img{width:1px}.d{width:2px}img{width:3px}", 0).as_deref(),
            Some("1px")
        );
        assert_eq!(
            width(".d{width:1px}.d{width:2px}", 0).as_deref(),
            Some("2px")
        );
    }

    #[test]
    fn media_queries_look_at_the_width() {
        let both = |css: &str| [0, 1].map(|view| width(css, view).is_some());
        let rule = "{img{width:1px}}";
        for (condition, expected) in [
            ("screen", [true, true]),
            ("print", [false, false]),
            ("not print", [true, true]),
            ("only screen and (max-width:480px)", [true, false]),
            ("(min-width: 600px)", [false, true]),
            ("(max-width:480px), (min-width:800px)", [true, true]),
            ("(prefers-color-scheme:dark)", [false, false]),
        ] {
            assert_eq!(
                both(&format!("@media {condition}{rule}")),
                expected,
                "{condition}"
            );
        }
        assert_eq!(
            both("@supports (display:grid){img{width:1px}}"),
            [true, true]
        );
        assert_eq!(
            both("@media (max-width:480px){@media (min-width:400px){img{width:1px}}}"),
            [false, false]
        );
    }
}
