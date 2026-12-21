//! Structured email signature configuration, JSON serialization, plaintext
//! rendering, and HTML rendering.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const MAX_SIGNATURE_JSON_BYTES: usize = 100_000;
pub const MAX_IMAGE_DATA_URI_CHARS: usize = 85_000;

/// Curated background swatches for signature portraits/logos.
pub const SIGNATURE_BG_SWATCHES: &[Option<&str>] = &[
    None,
    Some("#F4F1EA"),
    Some("#c3b8e0"),
    Some("#f0d9a8"),
    Some("#b9d6c3"),
    Some("#17150F"),
];

pub const ALL_SIGNATURE_BLOCKS: &[&str] = &[
    "name", "title", "studio", "phone", "website", "address", "claim", "rule",
];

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
            blocks: vec!["name".into(), "title".into(), "studio".into()],
            values: BTreeMap::new(),
            img: false,
            img_shape: SignatureImageShape::Circle,
            img_pos: SignatureImagePos::Left,
            img_data: None,
            img_width: 64,
            img_height: 64,
            img_border: false,
            img_padding: 0,
            img_background: None,
        }
    }
}

impl SignatureConfig {
    pub fn with_default_name(display_name: &str) -> Self {
        let mut cfg = Self::default();
        if !display_name.trim().is_empty() {
            cfg.values
                .insert("name".into(), display_name.trim().to_owned());
        }
        cfg
    }

    pub fn value(&self, block: &str) -> &str {
        self.values.get(block).map_or("", String::as_str)
    }

    pub fn is_empty(&self) -> bool {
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
        .retain(|b| ALL_SIGNATURE_BLOCKS.contains(&b.as_str()));
    cfg.img_width = cfg.img_width.clamp(24, 240);
    cfg.img_height = cfg.img_height.clamp(24, 240);
    cfg.img_padding = cfg.img_padding.min(16);
    if let Some(ref bg) = cfg.img_background
        && !is_valid_hex_color(bg)
    {
        cfg.img_background = None;
    }
    if let Some(ref data) = cfg.img_data
        && (data.len() > MAX_IMAGE_DATA_URI_CHARS || !data.starts_with("data:image/"))
    {
        cfg.img_data = None;
    }
    Some(cfg)
}

/// Renders a plaintext signature derived from `SignatureConfig` for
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

/// Renders a clean, email-client-compatible HTML snippet for `SignatureConfig`.
/// When `cid_src` is `Some(cid)` (e.g. `"cid:ferripost-sig"`), uses that for the
/// `<img>` src; otherwise embeds `img_data` directly when present.
pub fn render_signature_html(cfg: &SignatureConfig, cid_src: Option<&str>) -> String {
    if cfg.is_empty() {
        return String::new();
    }
    let mut text_html = String::new();
    for block in &cfg.blocks {
        if block == "rule" {
            text_html.push_str(
                "<div style=\"border-top:1px solid #d4d0c8;margin:6px 0;width:48px;\"></div>",
            );
            continue;
        }
        let val = cfg.value(block).trim();
        if val.is_empty() {
            continue;
        }
        let escaped = escape_html(val).replace('\n', "<br>");
        let style = match block.as_str() {
            "name" => "font-weight:600;font-size:14px;line-height:1.35;",
            "title" | "studio" => "font-size:13px;opacity:0.8;line-height:1.35;",
            "claim" => "font-style:italic;font-size:12px;opacity:0.7;margin-top:4px;",
            _ => "font-size:12px;opacity:0.75;line-height:1.4;",
        };
        text_html.push_str(&format!("<div style=\"{style}\">{escaped}</div>"));
    }

    let img_src = if cfg.img {
        cid_src.or(cfg.img_data.as_deref())
    } else {
        None
    };

    let Some(src) = img_src else {
        return format!("<div class=\"ferripost-signature\">{text_html}</div>");
    };

    let radius = match cfg.img_shape {
        SignatureImageShape::Circle => "50%",
        SignatureImageShape::Rounded => "8px",
        SignatureImageShape::Rect => "0",
    };
    let bg_css = cfg
        .img_background
        .as_deref()
        .map(|c| format!("background:{c};"))
        .unwrap_or_default();
    let border_css = if cfg.img_border {
        "border:1px solid #d4d0c8;"
    } else {
        ""
    };
    let pad = cfg.img_padding;
    let w = cfg.img_width;
    let h = cfg.img_height;
    let img_html = format!(
        "<div style=\"display:inline-block;width:{w}px;height:{h}px;padding:{pad}px;border-radius:{radius};overflow:hidden;{bg_css}{border_css}\">\
         <img src=\"{}\" alt=\"\" style=\"display:block;width:100%;height:100%;object-fit:{};border-radius:{radius};\" />\
         </div>",
        escape_html(src),
        if pad > 0 { "contain" } else { "cover" }
    );

    match cfg.img_pos {
        SignatureImagePos::Left => format!(
            "<table class=\"ferripost-signature\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\"><tr>\
             <td style=\"vertical-align:top;padding-right:12px;\">{img_html}</td>\
             <td style=\"vertical-align:top;\">{text_html}</td>\
             </tr></table>"
        ),
        SignatureImagePos::Top => format!(
            "<div class=\"ferripost-signature\"><div style=\"margin-bottom:8px;\">{img_html}</div>{text_html}</div>"
        ),
        SignatureImagePos::Bottom => format!(
            "<div class=\"ferripost-signature\">{text_html}<div style=\"margin-top:8px;\">{img_html}</div></div>"
        ),
    }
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

fn is_valid_hex_color(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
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
}
