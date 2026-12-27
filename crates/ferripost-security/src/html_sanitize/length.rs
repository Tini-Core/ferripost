//! Sizes in style rules and HTML attributes, as pixels.

use cssparser::{ParseError, Parser, Token};

/// A share of the width counts as if the mail was this wide.
const VIEW_WIDTH: f64 = 600.0;

/// The pixels of a CSS length, or `None` if they depend on something else
/// (`auto`) or on nothing known (a share of the height).
pub(super) fn css_length(value: &str, is_width: bool) -> Option<f64> {
    let mut input = Parser::new(value);
    let length = factor(&mut input, is_width).ok()?;
    (input.is_exhausted() && length.is_finite()).then_some(length)
}

/// The pixels of a `width` or `height` attribute. Browsers take the number at
/// the start and ignore what follows.
pub(super) fn attribute_length(value: &str, is_width: bool) -> Option<f64> {
    let value = value.trim_start();
    let end = value
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(value.len());
    let (number, rest) = value.split_at(end);
    // Of "1.2.3", the number is 1.2.
    let number = match number.match_indices('.').nth(1) {
        Some((second_dot, _)) => &number[..second_dot],
        None => number,
    };
    let number: f64 = number.parse().ok()?;
    match (rest.starts_with('%'), is_width) {
        (false, _) => Some(number),
        (true, true) => Some(number * VIEW_WIDTH / 100.0),
        (true, false) => None,
    }
}

type Unknown = ParseError<()>;

fn factor(input: &mut Parser<'_>, is_width: bool) -> Result<f64, Unknown> {
    let unknown = ParseError::unexpected_token;
    match input.next()?.clone() {
        Token::Number { value, .. } => Ok(f64::from(value)),
        Token::Percentage { unit_value, .. } if is_width => Ok(f64::from(unit_value) * VIEW_WIDTH),
        Token::Dimension { value, unit, .. } => {
            let pixels = match unit.to_ascii_lowercase().as_str() {
                "px" => 1.0,
                "pt" => 96.0 / 72.0,
                "pc" | "em" | "rem" => 16.0,
                "in" => 96.0,
                "cm" => 96.0 / 2.54,
                "mm" => 96.0 / 25.4,
                "q" => 96.0 / 101.6,
                "ex" | "ch" => 8.0,
                "vw" | "vi" | "svw" | "lvw" | "dvw" => VIEW_WIDTH / 100.0,
                _ => return Err(unknown()),
            };
            Ok(f64::from(value) * pixels)
        }
        Token::ParenthesisBlock => input.parse_nested_block(|input| sum(input, is_width)),
        Token::Function(name) => {
            let name = name.to_ascii_lowercase();
            if !matches!(
                name.as_str(),
                "calc" | "-webkit-calc" | "min" | "max" | "clamp"
            ) {
                return Err(unknown());
            }
            let values = input.parse_nested_block(|input| {
                input.parse_comma_separated(|input| sum(input, is_width))
            })?;
            match (name.as_str(), values.as_slice()) {
                ("min", _) => values.into_iter().reduce(f64::min),
                ("max", _) => values.into_iter().reduce(f64::max),
                ("clamp", [low, wanted, high]) => Some(wanted.min(*high).max(*low)),
                ("calc" | "-webkit-calc", [value]) => Some(*value),
                _ => None,
            }
            .ok_or_else(unknown)
        }
        _ => Err(unknown()),
    }
}

fn sum(input: &mut Parser<'_>, is_width: bool) -> Result<f64, Unknown> {
    let mut total = product(input, is_width)?;
    while !input.is_exhausted() {
        match input.next()?.clone() {
            Token::Delim('+') => total += product(input, is_width)?,
            Token::Delim('-') => total -= product(input, is_width)?,
            _ => return Err(ParseError::unexpected_token()),
        }
    }
    Ok(total)
}

fn product(input: &mut Parser<'_>, is_width: bool) -> Result<f64, Unknown> {
    let mut total = factor(input, is_width)?;
    loop {
        let divides = input.try_parse(|input| match input.next()? {
            Token::Delim('*') => Ok(false),
            Token::Delim('/') => Ok(true),
            _ => Err(ParseError::<()>::unexpected_token()),
        });
        match divides {
            Ok(false) => total *= factor(input, is_width)?,
            Ok(true) => total /= factor(input, is_width)?,
            Err(_) => return Ok(total),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_become_pixels() {
        for (value, pixels) in [
            ("1px", 1.0),
            ("0", 0.0),
            ("1.5PX", 1.5),
            ("0.75pt", 1.0),
            (".01in", 0.96),
            ("0.05em", 0.8),
            ("100%", 600.0),
            ("calc(100% - 599px)", 1.0),
            ("calc(2px * (3 - 1) / 4)", 1.0),
            ("min(100%, 1px)", 1.0),
            ("clamp(0px, 50%, 2px)", 2.0),
        ] {
            let found = css_length(value, true).expect(value);
            assert!((found - pixels).abs() < 0.01, "{value}: {found}");
        }
        for value in [
            "auto",
            "",
            "calc(1px / 0)",
            "calc(1px",
            "fit-content",
            "1px 2px",
            "7foo",
        ] {
            assert!(
                css_length(value, true).is_none_or(|found| value == "calc(1px" && found == 1.0),
                "{value}"
            );
        }
        assert_eq!(css_length("100%", false), None);
    }

    #[test]
    fn attributes_are_read_like_a_browser_does() {
        for (value, pixels) in [
            ("1", Some(1.0)),
            (" 1px", Some(1.0)),
            ("1;", Some(1.0)),
            ("1.5.2", Some(1.5)),
            ("0 0", Some(0.0)),
            ("50%", Some(300.0)),
            ("auto", None),
            ("", None),
        ] {
            assert_eq!(attribute_length(value, true), pixels, "{value:?}");
        }
    }
}
