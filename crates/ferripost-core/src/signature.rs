//! The signature of an account: built from blocks, or the user's own.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod layout;
pub use layout::*;

/// The setting holds up to 400,000 UTF-16 units, each at most 3 bytes.
pub const MAX_SIGNATURE_JSON_BYTES: usize = 3 * crate::settings::MAX_SIGNATURE_UNITS;
pub const MAX_IMAGE_DATA_URI_CHARS: usize = 85_000;
/// The most characters of an own signature, not counting its images.
pub const MAX_OWN_SIGNATURE_CHARS: usize = 60_000;
/// The most characters that the images of an own signature have together.
pub const MAX_OWN_IMAGES_CHARS: usize = 150_000;
/// The most own lines a built signature can have.
const MAX_TEXT_BLOCKS: usize = 9;

/// Curated background swatches for signature portraits/logos.
pub const SIGNATURE_BG_SWATCHES: &[Option<&str>] = &[
    None,
    Some("#F4F1EA"),
    Some("#c3b8e0"),
    Some("#f0d9a8"),
    Some("#b9d6c3"),
    Some("#17150F"),
];

/// Colors for the name, the lines and the links. `None` is black.
pub const SIGNATURE_ACCENTS: &[Option<&str>] = &[
    None,
    Some("#1f5f6b"),
    Some("#2456a6"),
    Some("#2f6b3c"),
    Some("#a63d2f"),
    Some("#6b3d8f"),
    Some("#8a5a00"),
];

/// The blocks a signature has at most once. Own lines are `text-1` to `text-9`.
pub const ALL_SIGNATURE_BLOCKS: &[&str] = &[
    "name", "title", "studio", "phone", "mobile", "email", "website", "address", "claim", "rule",
];

/// Whether a block is a line that the user worded.
pub fn is_text_block(block: &str) -> bool {
    block
        .strip_prefix("text-")
        .and_then(|number| number.parse().ok())
        .is_some_and(|number| (1..=MAX_TEXT_BLOCKS).contains(&number))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureMode {
    #[default]
    Builder,
    /// Text or HTML from the user.
    Own,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureDesign {
    /// One line below the other.
    #[default]
    Classic,
    /// Beside a colored line.
    Accent,
    /// Who and how to reach them, in one line each.
    Compact,
    /// Who on the left, how to reach them on the right.
    Columns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureFont {
    #[default]
    Sans,
    Serif,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureImageShape {
    #[default]
    Circle,
    Rounded,
    Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SignatureImagePos {
    #[default]
    Left,
    Top,
    Bottom,
}

/// Structured signature stored under `settings["sig.<accountId>"]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SignatureConfig {
    pub mode: SignatureMode,
    /// The own signature, as text or HTML. It stays while the builder is used,
    /// and the other way round.
    pub own: String,
    /// `data:` addresses of the images in `own`, which names them `cid:<key>`.
    pub own_images: BTreeMap<String, String>,
    pub design: SignatureDesign,
    pub accent: Option<String>,
    pub font: SignatureFont,
    pub blocks: Vec<String>,
    pub values: BTreeMap<String, String>,
    pub img: bool,
    pub img_shape: SignatureImageShape,
    pub img_pos: SignatureImagePos,
    pub img_data: Option<String>,
    pub img_width: u32,
    pub img_height: u32,
    pub img_border: bool,
    pub img_padding: u32,
    pub img_background: Option<String>,
}

impl Default for SignatureConfig {
    fn default() -> Self {
        Self {
            mode: SignatureMode::Builder,
            own: String::new(),
            own_images: BTreeMap::new(),
            design: SignatureDesign::Classic,
            accent: None,
            font: SignatureFont::Sans,
            blocks: vec!["name".into()],
            values: BTreeMap::new(),
            img: false,
            img_shape: SignatureImageShape::Circle,
            img_pos: SignatureImagePos::Left,
            img_data: None,
            img_width: 64,
            img_height: 64,
            img_border: true,
            img_padding: 0,
            img_background: None,
        }
    }
}

impl SignatureConfig {
    /// What a new signature starts with.
    pub fn with_default_name(display_name: &str) -> Self {
        let mut cfg = Self {
            design: SignatureDesign::Accent,
            accent: SIGNATURE_ACCENTS[1].map(str::to_owned),
            ..Self::default()
        };
        if !display_name.trim().is_empty() {
            cfg.values
                .insert("name".into(), display_name.trim().to_owned());
        }
        cfg
    }

    pub fn value(&self, block: &str) -> &str {
        self.values.get(block).map_or("", String::as_str)
    }

    /// Adds an empty line for own words, unless there are enough.
    pub fn add_text_block(&mut self) {
        let free = (1..=MAX_TEXT_BLOCKS)
            .map(|number| format!("text-{number}"))
            .find(|block| !self.blocks.contains(block));
        if let Some(block) = free {
            self.values.remove(&block);
            self.blocks.push(block);
        }
    }

    pub fn is_empty(&self) -> bool {
        if self.mode == SignatureMode::Own {
            return self.own.trim().is_empty();
        }
        let any_text = self
            .blocks
            .iter()
            .any(|b| b != "rule" && !self.value(b).trim().is_empty());
        !(any_text || self.img && self.img_data.is_some())
    }
}

/// Parses a `sig.<accountId>` setting value. Accepts either structured JSON or
/// falls back to `None` when empty/unparseable.
pub fn parse_signature_config(raw: &str) -> Option<SignatureConfig> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SIGNATURE_JSON_BYTES {
        return None;
    }
    let mut cfg: SignatureConfig = serde_json::from_str(trimmed).ok()?;
    cfg.blocks
        .retain(|b| ALL_SIGNATURE_BLOCKS.contains(&b.as_str()) || is_text_block(b));
    cfg.img_padding = cfg.img_padding.min(16);
    cfg.img_background = cfg.img_background.filter(|hex| is_hex_color(hex));
    cfg.accent = cfg.accent.filter(|hex| is_hex_color(hex));
    if let Some(ref data) = cfg.img_data
        && (data.len() > MAX_IMAGE_DATA_URI_CHARS || !data.starts_with("data:image/"))
    {
        cfg.img_data = None;
    }
    Some(cfg)
}

/// Renders the built signature as plain text, derived from `SignatureConfig` for
/// `accounts.signature` and `text/plain` email bodies.
pub fn render_signature_text(cfg: &SignatureConfig) -> String {
    let mut lines: Vec<String> = Vec::new();
    for block in &cfg.blocks {
        if block == "rule" {
            if !lines.is_empty() && lines.last().map(String::as_str) != Some("—") {
                lines.push("—".to_owned());
            }
            continue;
        }
        let val = cfg.value(block).trim();
        if !val.is_empty() {
            lines.push(val.to_owned());
        }
    }
    lines.join("\n")
}

/// The size of the signature image, the same in the app and in the mail.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SignatureImageLayout {
    pub width: u32,
    pub height: u32,
    pub padding: u32,
    /// The image fills the frame (circle) instead of fitting into it.
    pub cover: bool,
}

/// Fits an image into 180 x 80 pixels. A circle is always 64 pixels wide.
pub fn fit_signature_image(
    width: u32,
    height: u32,
    shape: SignatureImageShape,
    padding: u32,
) -> SignatureImageLayout {
    let padding = padding.min(16);
    if shape == SignatureImageShape::Circle {
        return SignatureImageLayout {
            width: 64,
            height: 64,
            padding,
            cover: true,
        };
    }
    let size = |pixels| f64::from(if pixels > 0 { pixels } else { 64 });
    let (width, height) = (size(width), size(height));
    let room = |max: u32| f64::from(max - padding * 2);
    let scale = (room(180) / width).min(room(80) / height).min(1.0);
    let fit = |pixels: f64| ((pixels * scale).round() as u32).max(1) + padding * 2;
    SignatureImageLayout {
        width: fit(width),
        height: fit(height),
        padding,
        cover: false,
    }
}

/// Whether an own signature is HTML and not plain text.
pub fn is_signature_html(source: &str) -> bool {
    const TAGS: &[&str] = &[
        "a", "b", "body", "br", "center", "div", "em", "font", "h1", "h2", "h3", "h4", "h5", "h6",
        "hr", "html", "i", "img", "li", "ol", "p", "small", "span", "strong", "style", "table",
        "tbody", "td", "tr", "u", "ul",
    ];
    source.split('<').skip(1).any(|rest| {
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
        // An address such as <b@example.com> is no tag.
        end.is_some_and(|end| {
            let name = rest[..end].to_ascii_lowercase();
            let ends = rest[end..].starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace());
            ends && TAGS.contains(&name.as_str())
        })
    })
}

/// Decodes a `data:image/...;base64,...` URI into `(mime_type, bytes)`.
pub fn decode_data_uri(uri: &str) -> Option<(String, Vec<u8>)> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, b64) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?.trim().to_ascii_lowercase();
    if !mime.starts_with("image/") {
        return None;
    }
    let bytes = base64_decode(b64.trim())?;
    if bytes.is_empty() {
        return None;
    }
    Some((mime, bytes))
}

/// Encodes `(mime_type, bytes)` into a `data:image/...;base64,...` URI.
pub fn encode_data_uri(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64_encode(bytes))
}

/// Whether `s` is a color such as `#1f5f6b`.
pub fn is_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_roundtrip_text_html_and_data_uri() {
        let uri = encode_data_uri("image/png", b"\x89PNGtest");
        let (mime, bytes) = decode_data_uri(&uri).expect("decode");
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, b"\x89PNGtest");

        let mut cfg = SignatureConfig::with_default_name("Ada Lovelace");
        cfg.blocks = vec!["name".into(), "rule".into(), "studio".into()];
        cfg.values
            .insert("studio".into(), "Analytical Engine".into());
        cfg.img = true;
        cfg.img_data = Some(uri);
        cfg.img_background = Some("#F4F1EA".into());

        let json = serde_json::to_string(&cfg).expect("json");
        let parsed = parse_signature_config(&json).expect("parsed");
        assert_eq!(parsed.value("name"), "Ada Lovelace");
        assert_eq!(
            render_signature_text(&parsed),
            "Ada Lovelace\n—\nAnalytical Engine"
        );
        let html = render_signature_html(&parsed, Some("cid:ferripost-sig"));
        assert!(html.contains("cid:ferripost-sig"));
        assert!(html.contains("Ada Lovelace"));
    }

    #[test]
    fn a_stored_signature_of_an_older_version_stays_as_it_was() {
        let old = r#"{"blocks":["name","gone"],"values":{"name":"Ada"},"img":false}"#;
        let config = parse_signature_config(old).expect("config");
        assert_eq!(config.mode, SignatureMode::Builder);
        assert_eq!(config.design, SignatureDesign::Classic);
        assert_eq!(config.accent, None);
        assert_eq!(config.blocks, ["name"]);
    }

    #[test]
    fn own_lines_have_an_end() {
        let mut config = SignatureConfig::default();
        for _ in 0..20 {
            config.add_text_block();
        }
        assert_eq!(config.blocks.len(), 1 + MAX_TEXT_BLOCKS);
        config.values.insert("text-2".into(), "gone".into());
        config.blocks.retain(|block| block != "text-2");
        config.add_text_block();
        assert_eq!(config.blocks.last().map(String::as_str), Some("text-2"));
        assert_eq!(config.value("text-2"), "", "a new line starts empty");
        assert!(!is_text_block("text-0") && !is_text_block("text-10") && !is_text_block("text-x"));
    }

    #[test]
    fn html_is_told_from_text() {
        for html in [
            "<b>Ada</b>",
            "Ada<br>",
            "<TABLE width=1>",
            "x</p >",
            "<img src=\"a\">",
        ] {
            assert!(is_signature_html(html), "{html}");
        }
        for text in ["", "Ada", "Ada <b@example.com>", "1 < 2 > 0", "<3", "a <b"] {
            assert!(!is_signature_html(text), "{text}");
        }
    }

    #[test]
    fn the_largest_signature_fits_into_the_setting() {
        let config = SignatureConfig {
            own: "\"".repeat(MAX_OWN_SIGNATURE_CHARS),
            own_images: [("image1".to_owned(), "A".repeat(MAX_OWN_IMAGES_CHARS))].into(),
            img_data: Some(format!(
                "data:image/{}",
                "A".repeat(MAX_IMAGE_DATA_URI_CHARS - 11)
            )),
            ..SignatureConfig::default()
        };
        let json = serde_json::to_string(&config).expect("json");
        assert!(crate::settings::validate_value("sig.1", &json).is_ok());
        assert_eq!(parse_signature_config(&json), Some(config));
    }

    #[test]
    fn an_image_keeps_its_proportions() {
        use SignatureImageShape::{Circle, Rect, Rounded};
        let size = |w, h, shape, padding| {
            let layout = fit_signature_image(w, h, shape, padding);
            (layout.width, layout.height)
        };
        assert_eq!(size(512, 128, Rounded, 0), (180, 45));
        assert_eq!(size(100, 400, Rect, 0), (20, 80));
        assert_eq!(size(40, 20, Rect, 4), (48, 28));
        assert_eq!(size(512, 128, Circle, 0), (64, 64));
        assert_eq!(size(0, 0, Rect, 99), (80, 80));

        let config = r#"{"img":true,"imgWidth":512,"imgHeight":128,"imgShape":"rect"}"#;
        let parsed = parse_signature_config(config).expect("config");
        assert!(parsed.img_border, "a border unless it was switched off");
        assert_eq!((parsed.img_width, parsed.img_height), (512, 128));
    }
}
