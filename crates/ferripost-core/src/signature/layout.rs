//! What a built signature looks like. The app and the mail both draw this
//! layout, so that the preview shows what recipients get.

use super::{
    SignatureConfig, SignatureDesign, SignatureFont, SignatureImagePos, SignatureImageShape,
    fit_signature_image, is_text_block,
};
use crate::{escape_html, https_address};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureInk {
    Strong,
    Muted,
    Accent,
}

/// The colors in the mail. A mail has no dark mode of its own.
pub const SIGNATURE_STRONG: &str = "#17150f";
pub const SIGNATURE_MUTED: &str = "#6e6759";
pub const SIGNATURE_IMAGE_BORDER: &str = "#d5d0c5";
/// The width of a divider, where the column has room for it.
pub const SIGNATURE_RULE_WIDTH: u32 = 220;
/// Between the image, the columns and their lines.
pub const SIGNATURE_GAP: u32 = 14;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignatureSpan {
    pub text: String,
    pub ink: SignatureInk,
    pub bold: bool,
    pub italic: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignatureLine {
    Rule,
    Text {
        /// In pixels.
        size: u32,
        spans: Vec<SignatureSpan>,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SignatureColumn {
    /// The width of the colored line on the left, 0 for none.
    pub edge: u32,
    pub lines: Vec<SignatureLine>,
}

/// Lays the blocks out. `placeholder` stands for blocks without a text; an
/// empty one leaves them out.
pub fn signature_layout(config: &SignatureConfig, placeholder: &str) -> Vec<SignatureColumn> {
    let mut lines = config.blocks.iter().filter_map(|block| {
        let value = Some(config.value(block).trim()).filter(|value| !value.is_empty());
        let value = value.unwrap_or(placeholder);
        (block == "rule" || !value.is_empty()).then_some((block.as_str(), value))
    });
    let one = |edge, lines| vec![SignatureColumn { edge, lines }];
    match config.design {
        SignatureDesign::Classic => one(0, lines.flat_map(|line| stacked(config, line)).collect()),
        SignatureDesign::Accent => one(3, lines.flat_map(|line| stacked(config, line)).collect()),
        SignatureDesign::Compact => one(0, joined(config, lines)),
        SignatureDesign::Columns => {
            let (mut who, mut reach) = (SignatureColumn::default(), SignatureColumn::default());
            reach.edge = 1;
            let mut contact = false;
            lines.by_ref().for_each(|line| {
                // A divider belongs to what stands before it.
                if line.0 != "rule" {
                    contact = is_contact(line.0);
                }
                let column = if contact { &mut reach } else { &mut who };
                column.lines.extend(stacked(config, line));
            });
            if who.lines.is_empty() || reach.lines.is_empty() {
                who.lines.append(&mut reach.lines);
                return vec![who];
            }
            vec![who, reach]
        }
    }
}

fn is_contact(block: &str) -> bool {
    matches!(block, "phone" | "mobile" | "email" | "website" | "address")
}

/// One block as lines of its own.
fn stacked(config: &SignatureConfig, (block, value): (&str, &str)) -> Vec<SignatureLine> {
    if block == "rule" {
        return vec![SignatureLine::Rule];
    }
    let label = match config.design {
        SignatureDesign::Accent | SignatureDesign::Columns => contact_label(block, value),
        SignatureDesign::Classic | SignatureDesign::Compact => None,
    };
    value
        .lines()
        .map(|line| {
            let mut spans = Vec::new();
            if let Some(label) = label {
                spans.push(SignatureSpan {
                    text: format!("{label}\u{a0}\u{a0}"),
                    ink: SignatureInk::Accent,
                    bold: true,
                    italic: false,
                    link: None,
                });
            }
            spans.push(span(config.design, block, line));
            let size = match block {
                "name" => 16,
                "title" | "studio" => 13,
                _ => 12,
            };
            SignatureLine::Text { size, spans }
        })
        .collect()
}

/// Neighbors of the same kind share a line.
fn joined<'a>(
    config: &SignatureConfig,
    blocks: impl Iterator<Item = (&'a str, &'a str)>,
) -> Vec<SignatureLine> {
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Who,
        Contact,
        Own,
    }
    let mut lines = Vec::new();
    let mut before = None;
    for (block, value) in blocks {
        if block == "rule" {
            lines.push(SignatureLine::Rule);
            before = None;
            continue;
        }
        let kind = match block {
            "name" | "title" | "studio" => Kind::Who,
            _ if is_contact(block) => Kind::Contact,
            _ => Kind::Own,
        };
        let value = value.lines().collect::<Vec<_>>().join(", ");
        let new = span(config.design, block, &value);
        match lines.last_mut() {
            Some(SignatureLine::Text { spans, .. })
                if kind != Kind::Own && before == Some(kind) =>
            {
                spans.push(SignatureSpan {
                    text: "  ·  ".to_owned(),
                    ink: SignatureInk::Muted,
                    bold: false,
                    italic: false,
                    link: None,
                });
                spans.push(new);
            }
            _ => lines.push(SignatureLine::Text {
                size: if kind == Kind::Who { 14 } else { 12 },
                spans: vec![new],
            }),
        }
        before = Some(kind);
    }
    lines
}

fn span(design: SignatureDesign, block: &str, value: &str) -> SignatureSpan {
    let classic = design == SignatureDesign::Classic;
    let link = link_target(block, value);
    let ink = match block {
        "name" => SignatureInk::Accent,
        "studio" => SignatureInk::Strong,
        _ if link.is_some() => SignatureInk::Accent,
        _ => SignatureInk::Muted,
    };
    SignatureSpan {
        text: if link.is_some() {
            shown_address(value).to_owned()
        } else {
            value.to_owned()
        },
        ink,
        bold: block == "name" || classic && block == "studio",
        italic: block == "claim" || classic && block == "title",
        link,
    }
}

/// The letter in front of a number or address, as on business cards.
fn contact_label(block: &str, value: &str) -> Option<&'static str> {
    let label = match block {
        "phone" => "T",
        "mobile" => "M",
        "email" => return Some("E"),
        "website" => return Some("W"),
        _ => return None,
    };
    // Someone who wrote "Tel." needs no letter.
    value
        .starts_with(|first: char| first.is_ascii_digit() || matches!(first, '+' | '('))
        .then_some(label)
}

/// Where a click on the block leads.
fn link_target(block: &str, value: &str) -> Option<String> {
    let whole = |address: &str| address.starts_with("https://") || address.starts_with("www.");
    match block {
        "email" => {
            let (name, host) = value.split_once('@')?;
            let plain = |part: &str| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_alphanumeric() || "._+-".contains(c))
            };
            (plain(name) && plain(host)).then(|| format!("mailto:{value}"))
        }
        "website" if value.contains('.') => web_address(value),
        _ if is_text_block(block) && whole(value) => web_address(value),
        _ => None,
    }
}

fn web_address(value: &str) -> Option<String> {
    let rest = value
        .strip_prefix("http://")
        .or_else(|| value.strip_prefix("https://"))
        .unwrap_or(value);
    https_address(Some(&format!("https://{rest}")))
}

/// An address without what nobody reads.
fn shown_address(value: &str) -> &str {
    let value = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .unwrap_or(value);
    value.strip_suffix('/').unwrap_or(value)
}

/// Renders the built signature as HTML that mail programs understand: tables
/// and inline styles. `cid_src`, such as `cid:ferripost-sig`, is the address of
/// the image; without it the image is embedded.
pub fn render_signature_html(cfg: &SignatureConfig, cid_src: Option<&str>) -> String {
    if cfg.is_empty() {
        return String::new();
    }
    let accent = cfg.accent.as_deref().unwrap_or(SIGNATURE_STRONG);
    let font = match cfg.font {
        SignatureFont::Sans => "Helvetica,Arial,sans-serif",
        SignatureFont::Serif => "Georgia,serif",
    };
    let columns = signature_layout(cfg, "");
    let single = columns.len() == 1;
    let mut cells: Vec<String> = Vec::new();
    for column in columns.iter().filter(|column| !column.lines.is_empty()) {
        let lines: String = column
            .lines
            .iter()
            .map(|line| line_html(line, accent, single))
            .collect();
        let edge = match column.edge {
            0 => String::new(),
            width => {
                format!("border-left:{width}px solid {accent};padding-left:{SIGNATURE_GAP}px;")
            }
        };
        cells.push(format!(
            "<td valign=\"top\" style=\"{edge}padding-right:{SIGNATURE_GAP}px;font-family:{font}\">{lines}</td>"
        ));
    }
    let image = cfg
        .img
        .then(|| cid_src.or(cfg.img_data.as_deref()))
        .flatten()
        .map(|src| image_html(cfg, src));
    if let (Some(image), SignatureImagePos::Left) = (&image, cfg.img_pos) {
        cells.insert(
            0,
            format!("<td valign=\"top\" style=\"padding-right:{SIGNATURE_GAP}px\">{image}</td>"),
        );
    }
    let text = if cells.is_empty() {
        String::new()
    } else {
        format!(
            "<table role=\"presentation\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\"><tr>{}</tr></table>",
            cells.concat()
        )
    };
    let gap = "<div style=\"height:10px;line-height:10px;font-size:1px\">&nbsp;</div>";
    let content = match (image, cfg.img_pos) {
        (Some(image), SignatureImagePos::Top) => format!("{image}{gap}{text}"),
        (Some(image), SignatureImagePos::Bottom) => format!("{text}{gap}{image}"),
        _ => text,
    };
    format!("<div style=\"margin-top:{SIGNATURE_GAP}px\">{content}</div>")
}

fn line_html(line: &SignatureLine, accent: &str, single: bool) -> String {
    let SignatureLine::Text { size, spans } = line else {
        // In a narrow column the divider must not make it wider.
        let width = if single {
            format!("width:{SIGNATURE_RULE_WIDTH}px;max-width:100%;")
        } else {
            String::new()
        };
        return format!(
            "<div style=\"{width}border-top:1px solid {accent};margin:7px 0;font-size:1px;line-height:1px\">&nbsp;</div>"
        );
    };
    let spans: String = spans
        .iter()
        .map(|span| {
            let color = match span.ink {
                SignatureInk::Strong => SIGNATURE_STRONG,
                SignatureInk::Muted => SIGNATURE_MUTED,
                SignatureInk::Accent => accent,
            };
            let mut style = format!("color:{color}");
            if span.bold {
                style.push_str(";font-weight:600");
            }
            if span.italic {
                style.push_str(";font-style:italic");
            }
            let text = escape_html(&span.text);
            match &span.link {
                Some(link) => format!(
                    "<a href=\"{}\" style=\"{style};text-decoration:none\">{text}</a>",
                    escape_html(link)
                ),
                None => format!("<span style=\"{style}\">{text}</span>"),
            }
        })
        .collect();
    format!("<div style=\"font-size:{size}px;line-height:1.5\">{spans}</div>")
}

fn image_html(cfg: &SignatureConfig, src: &str) -> String {
    let layout = fit_signature_image(
        cfg.img_width,
        cfg.img_height,
        cfg.img_shape,
        cfg.img_padding,
    );
    let (w, h) = (layout.width, layout.height);
    let radius = match cfg.img_shape {
        SignatureImageShape::Circle => "50%",
        SignatureImageShape::Rounded => "10px",
        SignatureImageShape::Rect => "0",
    };
    let background = cfg.img_background.as_deref().unwrap_or("transparent");
    let border = if cfg.img_border {
        format!("1px solid {SIGNATURE_IMAGE_BORDER}")
    } else {
        "none".to_owned()
    };
    let fit = if layout.cover { "cover" } else { "contain" };
    format!(
        "<img src=\"{}\" width=\"{w}\" height=\"{h}\" alt=\"\" style=\"display:block;box-sizing:border-box;\
         width:{w}px;height:{h}px;padding:{}px;border:{border};border-radius:{radius};\
         object-fit:{fit};background:{background}\">",
        escape_html(src),
        layout.padding,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(design: SignatureDesign) -> SignatureConfig {
        let values = [
            ("name", "Ada <Lovelace>"),
            ("title", "Analyst"),
            ("studio", "Engine & Co"),
            ("phone", "+1 202 555 0142"),
            ("email", "ada@engine.example"),
            ("website", "https://engine.example/"),
            ("address", "12 Main St\nLondon"),
            ("text-1", "www.engine.example/news"),
        ];
        SignatureConfig {
            blocks: values
                .iter()
                .map(|(block, _)| (*block).to_owned())
                .collect(),
            values: values
                .iter()
                .map(|(block, value)| ((*block).to_owned(), (*value).to_owned()))
                .collect(),
            design,
            accent: Some("#1f5f6b".to_owned()),
            ..SignatureConfig::default()
        }
    }

    fn texts(column: &SignatureColumn) -> Vec<String> {
        let text = |line: &SignatureLine| match line {
            SignatureLine::Rule => "—".to_owned(),
            SignatureLine::Text { spans, .. } => {
                spans.iter().map(|span| span.text.as_str()).collect()
            }
        };
        column.lines.iter().map(text).collect()
    }

    #[test]
    fn a_design_changes_the_layout_and_not_the_words() {
        let classic = signature_layout(&config(SignatureDesign::Classic), "");
        assert_eq!(classic.len(), 1);
        assert_eq!(
            texts(&classic[0]),
            [
                "Ada <Lovelace>",
                "Analyst",
                "Engine & Co",
                "+1 202 555 0142",
                "ada@engine.example",
                "engine.example",
                "12 Main St",
                "London",
                "www.engine.example/news"
            ]
        );
        let accent = signature_layout(&config(SignatureDesign::Accent), "");
        assert_eq!(accent[0].edge, 3);
        assert_eq!(texts(&accent[0])[3], "T\u{a0}\u{a0}+1 202 555 0142");

        let compact = signature_layout(&config(SignatureDesign::Compact), "");
        assert_eq!(
            texts(&compact[0]),
            [
                "Ada <Lovelace>  ·  Analyst  ·  Engine & Co",
                "+1 202 555 0142  ·  ada@engine.example  ·  engine.example  ·  12 Main St, London",
                "www.engine.example/news"
            ]
        );
        let columns = signature_layout(&config(SignatureDesign::Columns), "");
        assert_eq!(columns.len(), 2);
        assert_eq!(texts(&columns[0]).len(), 4, "own lines stay with the name");
        assert_eq!(texts(&columns[1]).len(), 5);
    }

    #[test]
    fn columns_need_something_on_both_sides() {
        let mut config = config(SignatureDesign::Columns);
        config.blocks = vec!["phone".into(), "rule".into()];
        let layout = signature_layout(&config, "");
        assert_eq!(layout.len(), 1);
        assert_eq!((layout[0].edge, layout[0].lines.len()), (0, 2));
    }

    #[test]
    fn empty_blocks_show_only_with_a_placeholder() {
        let mut config = config(SignatureDesign::Classic);
        config.blocks = vec!["name".into(), "claim".into()];
        assert_eq!(signature_layout(&config, "")[0].lines.len(), 1);
        assert_eq!(texts(&signature_layout(&config, "···")[0])[1], "···");
    }

    #[test]
    fn links_lead_only_to_safe_addresses() {
        let link = |block, value| link_target(block, value);
        assert_eq!(
            link("website", "engine.example").as_deref(),
            Some("https://engine.example/")
        );
        assert_eq!(
            link("website", "http://engine.example/a").as_deref(),
            Some("https://engine.example/a")
        );
        assert_eq!(link("website", "javascript:alert(1.0)"), None);
        assert_eq!(link("website", "on request"), None);
        assert_eq!(
            link("email", "ada@engine.example").as_deref(),
            Some("mailto:ada@engine.example")
        );
        assert_eq!(link("email", "a@b?bcc=c@d"), None);
        assert_eq!(link("text-1", "Open 9.30 to 17.00"), None);
        assert_eq!(link("title", "www.engine.example"), None);
    }

    #[test]
    fn a_word_in_front_of_a_number_replaces_the_letter() {
        assert_eq!(contact_label("phone", "+49 441 1"), Some("T"));
        assert_eq!(contact_label("mobile", "(0441) 1"), Some("M"));
        assert_eq!(contact_label("phone", "Tel. 0441 1"), None);
    }

    #[test]
    fn the_html_escapes_words_and_uses_the_accent() {
        let html = render_signature_html(&config(SignatureDesign::Columns), None);
        assert!(html.contains("Ada &lt;Lovelace&gt;"));
        assert!(html.contains("Engine &amp; Co"));
        assert!(html.contains("border-left:1px solid #1f5f6b"));
        assert!(html.contains("href=\"mailto:ada@engine.example\""));
        assert_eq!(html.matches("<td").count(), 2);
        assert_eq!(render_signature_html(&SignatureConfig::default(), None), "");
    }

    #[test]
    fn the_image_goes_where_it_was_put() {
        let mut config = config(SignatureDesign::Accent);
        config.img = true;
        config.img_data = Some("data:image/png;base64,AAAA".to_owned());
        let place = |position| {
            config.img_pos = position;
            let html = render_signature_html(&config, Some("cid:x"));
            (html.find("cid:x"), html.find("<table"), html.find("Ada"))
        };
        let mut place = place;
        let (image, table, name) = place(SignatureImagePos::Left);
        assert!(table < image && image < name);
        let (image, table, _) = place(SignatureImagePos::Top);
        assert!(image < table);
        let (image, _, name) = place(SignatureImagePos::Bottom);
        assert!(name < image);
    }
}
