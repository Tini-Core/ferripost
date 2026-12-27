//! The style rules of a mail, reduced to what only changes its look.
//!
//! `cssparser` reads the rules and they are written again from its tokens, so
//! escapes and comments cannot hide anything. Nothing here can load a file,
//! except for pictures that the caller lets through.

use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser, ToCss, Token,
    TokenSerializationType,
};

/// Blocks inside of blocks, in rules and in values. Deeper ones are dropped.
const MAX_NESTING: usize = 16;

/// Decides about the address of a picture: `Some` is the one to load instead.
pub(super) type PictureFilter<'a> = dyn FnMut(&str) -> Option<String> + 'a;

/// Something that must not stay. The rule or declaration around it is dropped.
type Rejected = ParseError<()>;

/// Cleans the content of a `<style>` element.
pub(super) fn clean_style_sheet(css: &str, pictures: &mut PictureFilter<'_>) -> String {
    let mut rules = Rules { pictures, depth: 0 };
    let clean = rules.read(&mut Parser::new(css));
    // A string may spell the end of the element around the rules.
    clean.replace("</", "<\\/")
}

/// Cleans the value of a `style` attribute.
pub(super) fn clean_declarations(css: &str, pictures: &mut PictureFilter<'_>) -> String {
    join(&read_declarations(&mut Parser::new(css), pictures))
}

/// The selectors and declarations of a cleaned style sheet that always hold.
/// Rules inside of `@media` and the like are left out.
pub(super) fn plain_rules(clean: &str) -> Vec<(String, String)> {
    StyleSheetParser::new(&mut Parser::new(clean), &mut PlainRules)
        .flatten()
        .collect()
}

struct PlainRules;

impl<'i> QualifiedRuleParser<'i> for PlainRules {
    type Prelude = String;
    type QualifiedRule = (String, String);
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<String, Rejected> {
        copy_without_files(input)
    }

    fn parse_block(
        &mut self,
        selectors: String,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<(String, String), Rejected> {
        // The addresses of pictures were checked before.
        let declarations = read_declarations(input, &mut |url| Some(url.to_owned()));
        Ok((selectors, join(&declarations)))
    }
}

impl<'i> AtRuleParser<'i> for PlainRules {
    type Prelude = ();
    type AtRule = (String, String);
    type Error = ();
}

fn join(declarations: &[(String, String)]) -> String {
    declarations
        .iter()
        .map(|(name, value)| format!("{name}:{value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// One declaration as the cascade sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Declaration {
    pub(super) name: String,
    /// In lower case and without `!important`.
    pub(super) value: String,
    pub(super) important: bool,
}

/// The declarations of a `style` attribute or of a block in a style sheet.
pub(super) fn declarations(input: &mut Parser<'_>) -> Vec<Declaration> {
    read_declarations(input, &mut |_| None)
        .into_iter()
        .map(|(name, value)| {
            let value = value.to_ascii_lowercase();
            let plain = value
                .strip_suffix("important")
                .and_then(|value| value.trim_end().strip_suffix('!'));
            Declaration {
                name,
                important: plain.is_some(),
                value: plain.unwrap_or(&value).trim().to_owned(),
            }
        })
        .collect()
}

/// The value of a property in a `style` attribute, in lower case and without
/// `!important`. As in a browser, an important declaration counts more than
/// any other, and then the last one.
pub(super) fn property(style: &str, name: &str) -> Option<String> {
    declarations(&mut Parser::new(style))
        .into_iter()
        .filter(|declaration| declaration.name == name)
        // Of equal ones, this takes the last.
        .max_by_key(|declaration| declaration.important)
        .map(|declaration| declaration.value)
}

fn read_declarations(
    input: &mut Parser<'_>,
    pictures: &mut PictureFilter<'_>,
) -> Vec<(String, String)> {
    RuleBodyParser::new(input, &mut Declarations { pictures })
        .flatten()
        .collect()
}

struct Rules<'a, 'p> {
    pictures: &'a mut PictureFilter<'p>,
    depth: usize,
}

impl Rules<'_, '_> {
    fn read(&mut self, input: &mut Parser<'_>) -> String {
        StyleSheetParser::new(input, self)
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// What stands before a block.
struct Prelude {
    text: String,
    /// The rule applies later, such as under the mouse or on paper. A picture
    /// that loads then would tell the sender about it.
    applies_later: bool,
}

impl<'i> QualifiedRuleParser<'i> for Rules<'_, '_> {
    type Prelude = Prelude;
    type QualifiedRule = String;
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<Prelude, Rejected> {
        let text = copy_without_files(input)?;
        let lower = text.to_ascii_lowercase();
        let applies_later = [":hover", ":active", ":focus", ":visited", ":target"]
            .iter()
            .any(|state| lower.contains(state));
        Ok(Prelude {
            text,
            applies_later,
        })
    }

    fn parse_block(
        &mut self,
        prelude: Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<String, Rejected> {
        let declarations = if prelude.applies_later {
            read_declarations(input, &mut |_| None)
        } else {
            read_declarations(input, self.pictures)
        };
        let body: Vec<String> = declarations
            .iter()
            .map(|(name, value)| format!("{name}:{value}"))
            .collect();
        Ok(format!("{}{{{}}}", prelude.text, body.join(";")))
    }
}

impl<'i> AtRuleParser<'i> for Rules<'_, '_> {
    type Prelude = Prelude;
    type AtRule = String;
    type Error = ();

    /// Imports, fonts and everything unknown are dropped.
    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Prelude, Rejected> {
        let name = name.to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "media" | "supports" | "keyframes" | "-webkit-keyframes"
        ) {
            return Err(ParseError::unexpected_token());
        }
        let condition = copy_without_files(input)?;
        let lower = condition.to_ascii_lowercase();
        // The sheet around the mail is white in dark mode as well, so colors
        // that the sender chose for a dark one would be unreadable.
        if lower.contains("prefers-color-scheme") && lower.contains("dark") {
            return Err(ParseError::unexpected_token());
        }
        Ok(Prelude {
            text: format!("@{name} {}", condition.trim()),
            applies_later: lower.contains("print"),
        })
    }

    fn parse_block(
        &mut self,
        prelude: Prelude,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<String, Rejected> {
        if self.depth >= MAX_NESTING {
            return Err(ParseError::unexpected_token());
        }
        let mut nothing = |_: &str| None;
        let mut inner = Rules {
            pictures: if prelude.applies_later {
                &mut nothing
            } else {
                &mut *self.pictures
            },
            depth: self.depth + 1,
        };
        Ok(format!("{}{{{}}}", prelude.text, inner.read(input)))
    }
}

struct Declarations<'a, 'p> {
    pictures: &'a mut PictureFilter<'p>,
}

impl<'i> DeclarationParser<'i> for Declarations<'_, '_> {
    type Declaration = (String, String);
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Result<Self::Declaration, Rejected> {
        let name = name.to_ascii_lowercase();
        // Only plain names: anything else is a trick or for another program.
        let plain = name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !plain
            || name.starts_with("mso-")
            || matches!(name.as_str(), "behavior" | "-moz-binding" | "color-scheme")
        {
            return Err(ParseError::unexpected_token());
        }
        let shows_pictures = ["background", "list-style", "border-image"]
            .iter()
            .any(|property| name.starts_with(property));
        let pictures = &mut *self.pictures;
        let mut value = String::new();
        copy_tokens(input, &mut value, 0, &mut |url| {
            shows_pictures.then(|| pictures(url))
        })?;
        let value = value.trim().to_owned();
        let lower = value.to_ascii_lowercase();
        // These would hold on to the edge of the view instead of the mail.
        let leaves_its_place =
            name == "position" && (lower.contains("fixed") || lower.contains("sticky"));
        if value.is_empty() || leaves_its_place {
            return Err(ParseError::unexpected_token());
        }
        Ok((name, value))
    }
}

impl<'i> AtRuleParser<'i> for Declarations<'_, '_> {
    type Prelude = ();
    type AtRule = (String, String);
    type Error = ();
}

impl<'i> QualifiedRuleParser<'i> for Declarations<'_, '_> {
    type Prelude = ();
    type QualifiedRule = (String, String);
    type Error = ();
}

impl<'i> RuleBodyItemParser<'i, (String, String), ()> for Declarations<'_, '_> {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        false
    }
}

/// Copies a selector or a condition, where no file belongs.
fn copy_without_files(input: &mut Parser<'_>) -> Result<String, Rejected> {
    let mut text = String::new();
    copy_tokens(input, &mut text, 0, &mut |_| None)?;
    Ok(text.trim().to_owned())
}

/// Writes the rest of `input` to `out`. `address` answers for each `url()`:
/// `None` rejects everything, `Some(None)` puts `none` in its place.
fn copy_tokens(
    input: &mut Parser<'_>,
    out: &mut String,
    depth: usize,
    address: &mut dyn FnMut(&str) -> Option<Option<String>>,
) -> Result<(), Rejected> {
    let mut before = TokenSerializationType::Nothing;
    while let Ok(token) = input.next_including_whitespace_and_comments().cloned() {
        if matches!(token, Token::Comment(_)) {
            continue;
        }
        let kind = token.serialization_type();
        if before.needs_separator_when_before(kind) {
            out.push_str("/**/");
        }
        before = kind;
        let end = match &token {
            Token::UnquotedUrl(url) => {
                push_picture(out, address(url).ok_or_else(ParseError::unexpected_token)?);
                continue;
            }
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                let url = input.parse_nested_block(|input| Ok(input.expect_string_cloned()?))?;
                push_picture(out, address(&url).ok_or_else(ParseError::unexpected_token)?);
                continue;
            }
            Token::Function(name) if loads_or_runs(name) => {
                return Err(ParseError::unexpected_token());
            }
            // The view is as high as the mail, so a share of its height would
            // make the mail grow forever.
            Token::Dimension { unit, .. } if is_share_of_view_height(unit) => {
                return Err(ParseError::unexpected_token());
            }
            Token::Function(_) | Token::ParenthesisBlock => Some(')'),
            Token::SquareBracketBlock => Some(']'),
            Token::CurlyBracketBlock
            | Token::BadUrl(_)
            | Token::BadString(_)
            | Token::CDO
            | Token::CDC => return Err(ParseError::unexpected_token()),
            _ => None,
        };
        if token.to_css(out).is_err() {
            return Err(ParseError::unexpected_token());
        }
        if let Some(end) = end {
            if depth >= MAX_NESTING {
                return Err(ParseError::unexpected_token());
            }
            input.parse_nested_block(|input| copy_tokens(input, out, depth + 1, address))?;
            out.push(end);
        }
    }
    Ok(())
}

fn push_picture(out: &mut String, url: Option<String>) {
    match url {
        Some(url) => {
            out.push_str("url(");
            // Writing to a string cannot fail.
            let _ = cssparser::serialize_string(&url, out);
            out.push(')');
        }
        None => out.push_str("none"),
    }
}

/// Functions besides `url()` that name files or once ran scripts.
fn loads_or_runs(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_prefix("-webkit-").unwrap_or(&name);
    matches!(
        name,
        "image-set" | "image" | "cross-fade" | "element" | "src" | "paint" | "expression"
    )
}

fn is_share_of_view_height(unit: &str) -> bool {
    let unit = unit.to_ascii_lowercase();
    let unit = unit.strip_prefix(['s', 'l', 'd']).unwrap_or(&unit);
    matches!(unit, "vh" | "vb" | "vmin" | "vmax")
}

#[cfg(test)]
#[path = "css_tests.rs"]
mod tests;
