//! Fail-closed HTML email sanitizer.
//!
//! Parses untrusted mail HTML with a real parser (an html5ever DOM tree walk —
//! never regex), removes active content and remote loads, and fails closed:
//! anything uncertain is dropped. Remote images are blocked by default; inline
//! `cid:` images are honored only for a raster mime allowlist (SVG is rejected)
//! and tracking pixels are removed unconditionally.
//!
//! Hardening (Wave 1 review):
//! * Inline CSS is fully parsed — every declaration is considered, `!important`
//!   is stripped, and later declarations override earlier ones, so
//!   `display:block; display:none !important` is detected as hidden and CSS
//!   `width:1px` overrides a benign HTML `width="100"` for tracking-pixel
//!   detection.
//! * Inline `cid:` image bytes are validated by magic bytes (PNG/JPEG/GIF/
//!   WebP/AVIF) against the declared MIME — disguised HTML/SVG/XML payloads
//!   labeled `image/png` are rejected.
//! * DOM traversal depth is bounded (128) and total expanded output is capped
//!   (16 MiB) with a bounded number of inline CID substitutions, so deeply
//!   nested markup or repeated `cid:` references cannot cause stack overflow or
//!   memory blowup.

use std::cell::RefCell;
use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ferripost_core::AppError;
use markup5ever::tendril::TendrilSink;
use markup5ever::{Attribute, QualName, ns};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};

use crate::HtmlSanitizer;

/// Maximum DOM traversal depth during sanitization; deeper subtrees are
/// dropped (fail-closed) instead of risking stack overflow.
const MAX_DOM_DEPTH: usize = 128;
/// Maximum total expanded output size in bytes (16 MiB). Sanitization fails
/// closed with `AppError::InvalidInput` beyond this.
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of inline `cid:` image substitutions per message, bounding
/// repeated-reference amplification.
const MAX_CID_SUBSTITUTIONS: usize = 64;

/// An inline image referenced by a `cid:` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineImage {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Options for [`MailHtmlSanitizer::sanitize_with_options`].
#[derive(Clone, Debug, Default)]
pub struct SanitizeOptions {
    pub remote_images_allowed: bool,
    pub inline_cid_images: HashMap<String, InlineImage>,
}

/// The sanitized result plus counters for the UI.
#[derive(Clone, Debug)]
pub struct SanitizedMailHtml {
    pub html: String,
    pub blocked_remote_images: usize,
    pub stripped_tracking_pixels: usize,
}

#[derive(Default)]
struct Counters {
    blocked: usize,
    tracking: usize,
    /// Number of inline cid: substitutions performed (bounded).
    cid_substitutions: usize,
    /// Running total of expanded cid: image bytes (bounded).
    cid_expanded_bytes: usize,
    /// Set when the depth bound dropped a subtree (fail-closed truncation).
    depth_truncated: bool,
}

/// Raster-only inline image allowlist. Explicitly rejects `image/svg+xml`
/// (scriptable) and any non-raster type.
pub fn is_allowed_inline_image_mime(mime: &str) -> bool {
    matches!(
        mime.trim().to_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
    )
}

/// Sniffs the leading magic bytes of `bytes` and returns the raster MIME they
/// genuinely indicate, or `None` when the payload is not a recognized raster
/// image (e.g. disguised HTML/SVG/XML). Used to validate inline `cid:` images
/// instead of trusting the declared `mime_type` alone.
fn detect_raster_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    // AVIF/AVIS: ISO BMFF with `ftypavif` / `ftypavis` brand at offset 4.
    if bytes.len() >= 12 && (&bytes[4..12] == b"ftypavif" || &bytes[4..12] == b"ftypavis") {
        return Some("image/avif");
    }
    None
}

/// True when `bytes` genuinely are a raster image whose sniffed MIME matches
/// the declared (allowlisted) `mime_type`.
fn raster_bytes_match_declared_mime(mime_type: &str, bytes: &[u8]) -> bool {
    if !is_allowed_inline_image_mime(mime_type) {
        return false;
    }
    let declared = mime_type.trim().to_lowercase();
    match detect_raster_mime(bytes) {
        Some(sniffed) => sniffed == declared,
        None => false,
    }
}

/// Splits a style attribute at `;` outside of parentheses and quotes.
fn split_declarations(style: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut quote: Option<char> = None;
    let mut current = String::new();
    for ch in style.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth = (depth - 1).max(0);
        } else if ch == ';' && depth == 0 {
            parts.push(std::mem::take(&mut current));
            continue;
        }
        current.push(ch);
    }
    parts.push(current);
    parts
}

/// Removes `/* ... */` CSS comments (an unterminated comment eats the rest).
fn strip_css_comments(style: &str) -> String {
    let b: Vec<char> = style.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '/' && i + 1 < b.len() && b[i + 1] == '*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Declarations that trigger network requests or lift the mail out of its box.
/// Whitespace- and case-insensitive; fails closed on any match.
fn is_forbidden_declaration(decl: &str) -> bool {
    let lower = decl.to_lowercase();
    // CSS backslash escapes (e.g. `\75rl(`) could bypass the patterns below.
    if lower.contains('\\') {
        return true;
    }
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    for pat in [
        "url(",
        "image-set(",
        "expression(",
        "@import",
        "-moz-binding",
        "behavior:",
        "position:fixed",
        "position:sticky",
    ] {
        if compact.contains(pat) {
            return true;
        }
    }
    false
}

/// Removes dangerous declarations from a style attribute; the rest is kept.
pub fn sanitize_inline_style(style: &str) -> String {
    let without_comments = strip_css_comments(style);
    split_declarations(&without_comments)
        .iter()
        .map(|d| d.trim())
        .filter(|d| !d.is_empty() && !is_forbidden_declaration(d))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Strips a trailing CSS `!important` (case/whitespace-insensitive) from a
/// declaration value, returning the clean value.
fn strip_important(value: &str) -> &str {
    let trimmed = value.trim();
    let lower = trimmed.to_lowercase();
    if let Some(idx) = lower.rfind("!important") {
        // Only strip when it is a suffix (allowing trailing whitespace).
        if lower[idx + "!important".len()..].trim().is_empty() {
            return trimmed[..idx].trim();
        }
    }
    trimmed
}

/// Returns the effective lowercased value of a CSS property in a style
/// attribute. ALL declarations are parsed (comments stripped first); a
/// trailing `!important` is removed; later declarations override earlier ones,
/// so `display:block; display:none !important` yields `none`.
fn style_prop(style: &str, prop: &str) -> Option<String> {
    let without_comments = strip_css_comments(style);
    let mut result: Option<String> = None;
    for decl in split_declarations(&without_comments) {
        let Some(idx) = decl.find(':') else {
            continue;
        };
        if idx == 0 {
            continue;
        }
        if !decl[..idx].trim().eq_ignore_ascii_case(prop) {
            continue;
        }
        let value = strip_important(&decl[idx + 1..]).to_lowercase();
        result = Some(value);
    }
    result
}

/// Parses a CSS length like "1", "2px" or "1.5" as a pixel number; returns
/// `None` for non-pixel values ("100%", "auto").
fn pixels(value: Option<&str>) -> Option<f64> {
    let v = value?.trim();
    let lower = v.to_lowercase();
    let num = match lower.strip_suffix("px") {
        Some(s) => s.trim(),
        None => lower.as_str(),
    };
    if num.is_empty() || !num.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    num.parse::<f64>().ok()
}

/// Tiny or hidden images (1x1, <=2px, display:none) are tracking pixels.
///
/// CSS wins over HTML attributes: an inline `style` `width`/`height` overrides
/// the presentational `width`/`height` attributes (matching browser cascade),
/// so `width="100"` with `style="width:1px"` is still flagged.
fn is_tracking_pixel(width: Option<&str>, height: Option<&str>, style: Option<&str>) -> bool {
    let style = style.unwrap_or("");
    if style_prop(style, "display").as_deref() == Some("none")
        || style_prop(style, "visibility").as_deref() == Some("hidden")
    {
        return true;
    }
    // Effective dimension: CSS declaration first (it overrides the HTML
    // attribute in the browser cascade), then the HTML attribute.
    let w = pixels(style_prop(style, "width").as_deref()).or_else(|| pixels(width));
    let h = pixels(style_prop(style, "height").as_deref()).or_else(|| pixels(height));
    w.is_some_and(|v| v <= 2.0) || h.is_some_and(|v| v <= 2.0)
}

/// True when the URI's scheme is in `allowed`, or it is a relative reference
/// (no scheme). Anything with a disallowed scheme (javascript:, data:, ...) is
/// rejected; control characters in a scheme keep it off the allowlist.
fn has_allowed_scheme(uri: &str, allowed: &[&str]) -> bool {
    let uri = uri.trim();
    for (i, b) in uri.bytes().enumerate() {
        match b {
            b':' => return allowed.contains(&uri[..i].to_lowercase().as_str()),
            b'/' | b'?' | b'#' => return true, // relative reference, no scheme
            _ => {}
        }
    }
    true // no colon at all -> relative reference
}

/// True for a safe raster `data:image/(png|jpeg|gif|webp|avif);base64,...` URI.
fn is_allowed_data_image(uri: &str) -> bool {
    let lower = uri.trim().to_lowercase();
    let Some(rest) = lower.strip_prefix("data:") else {
        return false;
    };
    let Some(semi) = rest.find(';') else {
        return false;
    };
    if !is_allowed_inline_image_mime(&rest[..semi]) {
        return false;
    }
    rest[semi..].starts_with(";base64,")
}

/// Tags whose entire subtree is dropped (active content / embedding vectors).
fn is_forbidden_tag(tag: &str) -> bool {
    matches!(
        tag.to_lowercase().as_str(),
        "script"
            | "style"
            | "form"
            | "input"
            | "button"
            | "iframe"
            | "object"
            | "embed"
            | "svg"
            | "math"
            | "link"
            | "meta"
            | "base"
            | "video"
            | "audio"
            | "applet"
            | "noscript"
            | "noembed"
            | "noframes"
            | "frame"
            | "frameset"
    )
}

/// Attributes dropped everywhere (URI-bearing or form-submission vectors).
/// `on*` event handlers are dropped separately by prefix.
fn is_forbidden_attr(name: &str) -> bool {
    matches!(
        name,
        "srcset"
            | "formaction"
            | "background"
            | "poster"
            | "action"
            | "data"
            | "codebase"
            | "archive"
            | "ping"
    )
}

/// Replaces a node's children with the sanitized subset. The handle list is
/// cloned first so recursive calls never hold a borrow across a mutation.
/// `depth` bounds recursion; beyond [`MAX_DOM_DEPTH`] the subtree is dropped
/// (fail-closed) rather than overflowing the stack.
fn sanitize_children(node: &Handle, opts: &SanitizeOptions, counters: &mut Counters, depth: usize) {
    if depth > MAX_DOM_DEPTH {
        counters.depth_truncated = true;
        node.children.borrow_mut().clear();
        return;
    }
    let children: Vec<Handle> = node.children.borrow().clone();
    let mut kept = Vec::new();
    for child in &children {
        if sanitize_node(child, opts, counters, depth + 1) {
            kept.push(without_raw_text(child));
        }
    }
    *node.children.borrow_mut() = kept;
}

/// Turns `<xmp>` and `<plaintext>` into `<pre>`, which looks the same. The
/// serializer writes their text unescaped, so markup in it could come alive in
/// a parser that reads the output differently.
fn without_raw_text(node: &Handle) -> Handle {
    let NodeData::Element { name, attrs, .. } = &node.data else {
        return node.clone();
    };
    if !matches!(name.local.to_lowercase().as_str(), "xmp" | "plaintext") {
        return node.clone();
    }
    let pre = Node::new(NodeData::Element {
        name: QualName::new(None, name.ns.clone(), "pre".into()),
        attrs: attrs.clone(),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    });
    *pre.children.borrow_mut() = node.children.take();
    pre
}

/// Recursively sanitizes a node; returns false when the node (and its subtree)
/// must be dropped. Mutates the tree in place. `depth` is the current traversal
/// depth (document = 0).
fn sanitize_node(
    node: &Handle,
    opts: &SanitizeOptions,
    counters: &mut Counters,
    depth: usize,
) -> bool {
    if depth > MAX_DOM_DEPTH {
        counters.depth_truncated = true;
        return false;
    }
    match &node.data {
        NodeData::Document => {
            sanitize_children(node, opts, counters, depth);
            true
        }
        NodeData::Doctype { .. }
        | NodeData::Comment { .. }
        | NodeData::ProcessingInstruction { .. } => false,
        NodeData::Text { .. } => true,
        NodeData::Element { name, attrs, .. } => {
            let tag = name.local.as_ref();
            if is_forbidden_tag(tag) {
                return false;
            }
            let keep = if tag.eq_ignore_ascii_case("img") {
                sanitize_img(attrs, opts, counters)
            } else {
                sanitize_attributes(attrs);
                true
            };
            if !keep {
                return false;
            }
            sanitize_children(node, opts, counters, depth);
            true
        }
    }
}

/// Drops event handlers and forbidden attributes, sanitizes `style`, and
/// validates `href`/`src` schemes on non-img elements.
fn sanitize_attributes(attrs: &RefCell<Vec<Attribute>>) {
    let old = attrs.borrow();
    let mut kept: Vec<Attribute> = Vec::new();
    for attr in old.iter() {
        let lower = attr.name.local.as_ref().to_lowercase();
        if lower.starts_with("on") || is_forbidden_attr(&lower) {
            continue;
        }
        if lower == "style" {
            let cleaned = sanitize_inline_style(attr.value.as_ref());
            if cleaned.is_empty() {
                continue;
            }
            kept.push(Attribute {
                name: attr.name.clone(),
                value: cleaned.into(),
            });
            continue;
        }
        if lower == "href"
            && !has_allowed_scheme(attr.value.as_ref(), &["https", "http", "mailto", "cid"])
        {
            continue;
        }
        if lower == "src" {
            let v = attr.value.as_ref();
            if !has_allowed_scheme(v, &["https", "cid"]) && !is_allowed_data_image(v) {
                continue;
            }
        }
        kept.push(attr.clone());
    }
    drop(old);
    *attrs.borrow_mut() = kept;
}

/// Reads an attribute value by (case-insensitive) name.
fn attr_value(attrs: &RefCell<Vec<Attribute>>, name: &str) -> Option<String> {
    attrs
        .borrow()
        .iter()
        .find(|a| a.name.local.as_ref().eq_ignore_ascii_case(name))
        .map(|a| a.value.as_ref().to_string())
}

/// What to do with an `<img>` `src` after inspection.
enum ImgSrc {
    /// Keep (or replace, for cid:) the src with this value.
    Keep(String),
    /// Drop the src attribute.
    Remove,
    /// Drop the src and mark the image as blocked (`data-blocked="1"`).
    Blocked,
}

/// Sanitizes an `<img>`. Returns false when the whole image is dropped
/// (tracking pixel). Resolves cid:/data:/remote src per the options.
///
/// Inline `cid:` images are validated by magic bytes against the declared MIME
/// (disguised SVG/HTML payloads are rejected) and are bounded in count and
/// total expanded bytes so repeated references cannot amplify memory.
fn sanitize_img(
    attrs: &RefCell<Vec<Attribute>>,
    opts: &SanitizeOptions,
    counters: &mut Counters,
) -> bool {
    let width = attr_value(attrs, "width");
    let height = attr_value(attrs, "height");
    let style = attr_value(attrs, "style");
    let src = attr_value(attrs, "src").unwrap_or_default();
    let src = src.trim().to_string();

    // Tracking pixels are removed unconditionally — even when remote images are
    // allowed — and never count as blocked.
    if is_tracking_pixel(width.as_deref(), height.as_deref(), style.as_deref()) {
        counters.tracking += 1;
        return false;
    }

    let lower = src.to_lowercase();
    let decision = if src.is_empty() {
        ImgSrc::Remove
    } else if lower.starts_with("cid:") {
        let cid = &src[4..];
        match opts.inline_cid_images.get(cid) {
            Some(img)
                if raster_bytes_match_declared_mime(&img.mime_type, &img.bytes)
                    && counters.cid_substitutions < MAX_CID_SUBSTITUTIONS
                    && counters.cid_expanded_bytes + img.bytes.len() <= MAX_OUTPUT_BYTES =>
            {
                counters.cid_substitutions += 1;
                counters.cid_expanded_bytes += img.bytes.len();
                ImgSrc::Keep(format!(
                    "data:{};base64,{}",
                    img.mime_type.to_lowercase(),
                    BASE64.encode(&img.bytes)
                ))
            }
            // Unknown cid, disallowed mime, magic-byte mismatch (disguised
            // payload), or past the substitution/byte budget: drop src.
            _ => ImgSrc::Remove,
        }
    } else if lower.starts_with("data:") {
        if is_allowed_data_image(&src) {
            ImgSrc::Keep(src.clone())
        } else {
            ImgSrc::Remove
        }
    } else if lower.starts_with("https:") {
        if opts.remote_images_allowed {
            ImgSrc::Keep(src.clone())
        } else {
            counters.blocked += 1;
            ImgSrc::Blocked
        }
    } else {
        // http:, javascript:, relative, ... -> drop src (CSP allows https: only).
        ImgSrc::Remove
    };

    rebuild_img_attrs(attrs, &decision);
    true
}

/// Rebuilds an img's attributes: drops handlers/forbidden attrs, sanitizes
/// `style`, and applies the src decision (keep/replace, remove, or block).
fn rebuild_img_attrs(attrs: &RefCell<Vec<Attribute>>, decision: &ImgSrc) {
    let old = attrs.borrow();
    let mut kept: Vec<Attribute> = Vec::new();
    for attr in old.iter() {
        let lower = attr.name.local.as_ref().to_lowercase();
        if lower.starts_with("on") || is_forbidden_attr(&lower) {
            continue;
        }
        if lower == "src" || lower == "data-blocked" {
            continue; // re-applied from the decision below
        }
        if lower == "style" {
            let cleaned = sanitize_inline_style(attr.value.as_ref());
            if cleaned.is_empty() {
                continue;
            }
            kept.push(Attribute {
                name: attr.name.clone(),
                value: cleaned.into(),
            });
            continue;
        }
        kept.push(attr.clone());
    }
    match decision {
        ImgSrc::Keep(v) => kept.push(Attribute {
            name: QualName::new(None, ns!(), "src".into()),
            value: v.clone().into(),
        }),
        ImgSrc::Remove => {}
        ImgSrc::Blocked => kept.push(Attribute {
            name: QualName::new(None, ns!(), "data-blocked".into()),
            value: "1".into(),
        }),
    }
    drop(old);
    *attrs.borrow_mut() = kept;
}

/// Finds the first `<body>` element in the parsed document (iterative to avoid
/// unbounded recursion on adversarially deep trees).
fn find_body(node: &Handle) -> Option<Handle> {
    let mut stack: Vec<Handle> = vec![node.clone()];
    while let Some(current) = stack.pop() {
        if let NodeData::Element { name, .. } = &current.data
            && name.local.as_ref().eq_ignore_ascii_case("body")
        {
            return Some(current);
        }
        let children: Vec<Handle> = current.children.borrow().clone();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    None
}

/// Fail-closed HTML sanitizer for mail bodies.
#[derive(Debug, Default, Clone, Copy)]
pub struct MailHtmlSanitizer;

impl MailHtmlSanitizer {
    pub fn new() -> Self {
        Self
    }

    /// Sanitizes with explicit options, returning counters for the UI.
    ///
    /// Fails closed with [`AppError::InvalidInput`] when the expanded output
    /// would exceed [`MAX_OUTPUT_BYTES`].
    pub fn sanitize_with_options(
        &self,
        html: &str,
        opts: &SanitizeOptions,
    ) -> Result<SanitizedMailHtml, AppError> {
        if html.len() > MAX_OUTPUT_BYTES {
            return Err(AppError::InvalidInput);
        }
        let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
        let mut counters = Counters::default();
        sanitize_node(&dom.document, opts, &mut counters, 0);
        let body = find_body(&dom.document).ok_or(AppError::InvalidInput)?;
        // Default SerializeOpts uses TraversalScope::ChildrenOnly, so serializing
        // the <body> handle emits exactly its (sanitized) inner HTML.
        let mut bytes: Vec<u8> = Vec::new();
        html5ever::serialize(
            &mut bytes,
            &SerializableHandle::from(body),
            Default::default(),
        )
        .map_err(|_| AppError::InvalidInput)?;
        if bytes.len() > MAX_OUTPUT_BYTES {
            return Err(AppError::InvalidInput);
        }
        let out = String::from_utf8_lossy(&bytes).to_string();
        Ok(SanitizedMailHtml {
            html: out,
            blocked_remote_images: counters.blocked,
            stripped_tracking_pixels: counters.tracking,
        })
    }
}

impl HtmlSanitizer for MailHtmlSanitizer {
    /// Fail-closed default: no remote images, no inline cid images.
    fn sanitize(&self, untrusted_html: &str) -> Result<String, AppError> {
        Ok(self
            .sanitize_with_options(untrusted_html, &SanitizeOptions::default())?
            .html)
    }
}

/// CSP for the sandboxed mail frame: load nothing by default; images only from
/// data:/cid: (plus https: once remote images are approved).
pub fn mail_frame_csp(remote_allowed: bool) -> String {
    let img = if remote_allowed {
        "data: cid: https:"
    } else {
        "data: cid:"
    };
    format!(
        "default-src 'none'; img-src {img}; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"
    )
}

/// Reading typography for the mail surface (Paper style, light background).
fn frame_css(text_px: f64) -> String {
    let template = "html{display:flow-root}\nbody{display:flow-root;margin:0;padding:16px 20px;overflow-x:hidden;font:__PX__px/1.625 Newsreader,Georgia,serif;color:#26221a;overflow-wrap:break-word;max-width:680px;background:#ffffff}\na{color:#1d4ed8;text-decoration:underline}\nimg{height:auto;max-width:100%}\nimg[data-blocked]{display:inline-block;min-width:24px;min-height:24px;border:1px dashed #d4d4d4;border-radius:4px;background:#f5f5f5}\ntable{max-width:100%}\n";
    template.replace("__PX__", &text_px.to_string())
}

/// Builds the srcdoc document for the sandboxed mail iframe. `body_html` must
/// already be sanitized. `text_scale` scales text the mail does not size itself.
pub fn build_mail_srcdoc(body_html: &str, remote_allowed: bool, text_scale: f32) -> String {
    let scale = if text_scale.is_finite() && text_scale > 0.0 {
        f64::from(text_scale)
    } else {
        1.0
    };
    let text_px = (15.0 * scale * 10.0).round() / 10.0;
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">\n<style>{}</style></head><body>{}</body></html>",
        mail_frame_csp(remote_allowed),
        frame_css(text_px),
        body_html
    )
}

#[cfg(test)]
mod tests;
