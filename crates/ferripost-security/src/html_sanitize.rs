//! Fail-closed HTML email sanitizer.
//!
//! Parses untrusted mail HTML with a real parser (an html5ever DOM tree walk —
//! never regex), removes active content and remote loads, and fails closed:
//! anything uncertain is dropped. Remote images are blocked by default; inline
//! `cid:` images are honored only for a raster mime allowlist (SVG is rejected)
//! and tracking pixels never load.
//!
//! What only changes the look stays, so that mail appears as its sender made
//! it: style sheets, the attributes of `<body>`, and the space that a removed
//! image took.
//!
//! Hardening:
//! * CSS is parsed and written again ([`css`]), so escapes, comments and
//!   `!important` hide nothing, and CSS `width:1px` overrides a benign HTML
//!   `width="100"` for tracking-pixel detection.
//! * Only the magic bytes (PNG/JPEG/GIF/WebP/AVIF) of an inline `cid:` image
//!   decide its type. Senders often declare a wrong one, and disguised
//!   HTML/SVG/XML payloads are rejected whatever they claim to be.
//! * DOM traversal depth, the size of the output and the size of all inline
//!   images are bounded, so deeply nested markup or repeated `cid:` references
//!   cannot cause stack overflow or memory blowup.

use std::cell::RefCell;
use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ferripost_core::AppError;
use markup5ever::interface::QuirksMode;
use markup5ever::tendril::TendrilSink;
use markup5ever::{Attribute, QualName, ns};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};

mod css;
mod portable;

pub use portable::PortableHtml;

/// Maximum DOM traversal depth during sanitization; deeper subtrees are
/// dropped (fail-closed) instead of risking stack overflow. WebKit has the
/// same limit. A long exchange of mails easily passes 128.
pub const MAX_DOM_DEPTH: usize = 512;
/// Maximum output size in bytes (16 MiB), not counting inline images.
/// Sanitization fails closed with `AppError::InvalidInput` beyond this.
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of inline `cid:` image substitutions per message, bounding
/// repeated-reference amplification.
const MAX_CID_SUBSTITUTIONS: usize = 256;
/// Maximum size of all inline images of a message.
const MAX_CID_BYTES: usize = 48 * 1024 * 1024;
/// A transparent GIF. It holds the place of an image that must not load.
const EMPTY_IMAGE: &str =
    "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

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
#[derive(Clone, Debug, Default)]
pub struct SanitizedMailHtml {
    /// The content of `<body>`.
    pub html: String,
    /// The rules of all `<style>` elements.
    pub style_sheet: String,
    /// The attributes of `<body>` as HTML, without `style`.
    pub body_attributes: String,
    /// The `style` of `<body>`.
    pub body_style: String,
    /// The mail asks for the layout of current web pages. Older layouts leave
    /// no gap below an image in a table.
    pub standards_mode: bool,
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
    /// Length of the `data:` addresses made from cid: images.
    cid_output_bytes: usize,
    style_sheet: String,
    /// Set when the depth bound dropped a subtree (fail-closed truncation).
    depth_truncated: bool,
}

/// Raster-only inline image allowlist. Explicitly rejects `image/svg+xml`
/// (scriptable) and any non-raster type.
pub fn is_allowed_inline_image_mime(mime: &str) -> bool {
    matches!(
        mime.trim().to_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp" | "image/avif"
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

/// Removes dangerous declarations from a style attribute; the rest is kept.
/// Images behind the text are replaced by `none`.
pub fn sanitize_inline_style(style: &str) -> String {
    css::clean_declarations(style, &mut |_| None)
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

/// What the size of an image says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageSize {
    Normal,
    /// A line or a gap in the layout. It could report as well as a pixel.
    Spacer,
    /// Tiny or hidden (1x1, <=2px, display:none).
    Pixel,
}

/// Tells tracking pixels and spacers from images to look at.
///
/// CSS wins over HTML attributes: an inline `style` `width`/`height` overrides
/// the presentational `width`/`height` attributes (matching browser cascade),
/// so `width="100"` with `style="width:1px"` is still flagged.
fn image_size(width: Option<&str>, height: Option<&str>, style: Option<&str>) -> ImageSize {
    let style_prop = |name| css::property(style.unwrap_or(""), name);
    if style_prop("display").as_deref() == Some("none")
        || style_prop("visibility").as_deref() == Some("hidden")
    {
        return ImageSize::Pixel;
    }
    // Effective dimension: CSS declaration first (it overrides the HTML
    // attribute in the browser cascade), then the HTML attribute.
    let w = pixels(style_prop("width").as_deref()).or_else(|| pixels(width));
    let h = pixels(style_prop("height").as_deref()).or_else(|| pixels(height));
    let tiny = |v: Option<f64>| v.is_some_and(|v| v <= 2.0);
    match (tiny(w), tiny(h)) {
        (false, false) => ImageSize::Normal,
        (true, false) if h.is_some_and(|h| h > 0.0) && w != Some(0.0) => ImageSize::Spacer,
        (false, true) if w.is_some_and(|w| w > 0.0) && h != Some(0.0) => ImageSize::Spacer,
        _ => ImageSize::Pixel,
    }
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
            | "input"
            | "iframe"
            | "embed"
            | "svg"
            | "math"
            | "link"
            | "meta"
            | "base"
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
        // `<img>` gets its checked address back afterwards.
        "src"
            | "srcset"
            | "formaction"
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
            kept.push(without_function(child));
        }
    }
    *node.children.borrow_mut() = kept;
}

/// The harmless element that takes the place of one that does something, and
/// keeps its content. Some shops put a whole mail into a `<form>`.
fn replacement_tag(tag: &str) -> Option<&'static str> {
    match tag.to_lowercase().as_str() {
        "form" => Some("div"),
        // What stands in a player is for programs that cannot play it.
        "button" | "video" | "audio" | "object" => Some("span"),
        // These look the same as `<pre>`. The serializer writes their text
        // unescaped, so markup in it could come alive in a parser that reads
        // the output differently.
        "xmp" | "plaintext" => Some("pre"),
        _ => None,
    }
}

fn without_function(node: &Handle) -> Handle {
    let NodeData::Element { name, attrs, .. } = &node.data else {
        return node.clone();
    };
    let Some(tag) = replacement_tag(name.local.as_ref()) else {
        return node.clone();
    };
    let replacement = Node::new(NodeData::Element {
        name: QualName::new(None, name.ns.clone(), tag.into()),
        attrs: attrs.clone(),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    });
    *replacement.children.borrow_mut() = node.children.take();
    replacement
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
            if tag.eq_ignore_ascii_case("style") {
                collect_style(node, attrs, opts, counters);
                return false;
            }
            let keep = if tag.eq_ignore_ascii_case("img") {
                sanitize_img(attrs, opts, counters)
            } else {
                sanitize_attributes(attrs, opts, counters);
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

/// Moves the rules of a `<style>` element to the others of the mail.
fn collect_style(
    node: &Handle,
    attrs: &RefCell<Vec<Attribute>>,
    opts: &SanitizeOptions,
    counters: &mut Counters,
) {
    let mut rules = String::new();
    for child in node.children.borrow().iter() {
        if let NodeData::Text { contents } = &child.data {
            rules.push_str(&contents.borrow());
        }
    }
    if let Some(media) = attr_value(attrs, "media").filter(|media| !media.trim().is_empty()) {
        rules = format!("@media {media} {{{rules}\n}}");
    }
    let clean = css::clean_style_sheet(&rules, &mut |url| resolve_image(url, opts, counters).url());
    counters.style_sheet.push_str(&clean);
    counters.style_sheet.push('\n');
}

/// Drops event handlers and forbidden attributes, sanitizes `style` and
/// background images, and validates the schemes of links.
fn sanitize_attributes(
    attrs: &RefCell<Vec<Attribute>>,
    opts: &SanitizeOptions,
    counters: &mut Counters,
) {
    let mut kept: Vec<Attribute> = Vec::new();
    for attr in attrs.borrow().iter() {
        let lower = attr.name.local.to_lowercase();
        if lower.starts_with("on") || is_forbidden_attr(&lower) {
            continue;
        }
        let value = attr.value.as_ref();
        let replaced = match lower.as_str() {
            "style" => Some(css::clean_declarations(value, &mut |url| {
                resolve_image(url, opts, counters).url()
            })),
            "background" => Some(
                resolve_image(value, opts, counters)
                    .url()
                    .unwrap_or_default(),
            ),
            "href" if !has_allowed_scheme(value, &["https", "http", "mailto", "cid"]) => continue,
            _ => None,
        };
        match replaced {
            None => kept.push(attr.clone()),
            Some(value) if value.is_empty() => {}
            Some(value) => kept.push(Attribute {
                name: attr.name.clone(),
                value: value.into(),
            }),
        }
    }
    *attrs.borrow_mut() = kept;
}

/// Reads an attribute value by (case-insensitive) name.
fn attr_value(attrs: &RefCell<Vec<Attribute>>, name: &str) -> Option<String> {
    attrs
        .borrow()
        .iter()
        .find(|a| a.name.local.eq_str_ignore_ascii_case(name))
        .map(|a| a.value.as_ref().to_string())
}

/// What to do with the address of an image after inspection.
enum ImgSrc {
    /// Keep (or replace, for cid:) the address with this value.
    Keep(String),
    /// Drop the address.
    Remove,
    /// Drop the address until the user lets remote images load.
    Blocked,
}

impl ImgSrc {
    fn url(self) -> Option<String> {
        match self {
            Self::Keep(url) => Some(url),
            Self::Remove | Self::Blocked => None,
        }
    }
}

/// The inline image that a `cid:` address names. Some programs write the
/// address with `%40` instead of `@` or in other letters than the part.
fn find_inline_image<'a>(cid: &str, opts: &'a SanitizeOptions) -> Option<&'a InlineImage> {
    let images = &opts.inline_cid_images;
    images.get(cid).or_else(|| {
        let decoded = percent_encoding::percent_decode_str(cid).decode_utf8_lossy();
        images.get(decoded.as_ref()).or_else(|| {
            images
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(&decoded))
                .map(|(_, image)| image)
        })
    })
}

/// Decides about the address of an image, in an `<img>` or behind the text.
///
/// Inline `cid:` images are recognized by magic bytes (disguised SVG/HTML
/// payloads are rejected) and are bounded in count and total expanded bytes so
/// repeated references cannot amplify memory.
fn resolve_image(src: &str, opts: &SanitizeOptions, counters: &mut Counters) -> ImgSrc {
    let src = src.trim();
    let lower = src.to_lowercase();
    if lower.starts_with("cid:") {
        let Some(image) = find_inline_image(&src[4..], opts) else {
            return ImgSrc::Remove;
        };
        let size = counters.cid_expanded_bytes + image.bytes.len();
        let Some(mime_type) = detect_raster_mime(&image.bytes).filter(|_| {
            counters.cid_substitutions < MAX_CID_SUBSTITUTIONS && size <= MAX_CID_BYTES
        }) else {
            return ImgSrc::Remove;
        };
        let url = format!("data:{mime_type};base64,{}", BASE64.encode(&image.bytes));
        counters.cid_substitutions += 1;
        counters.cid_expanded_bytes = size;
        counters.cid_output_bytes += url.len();
        return ImgSrc::Keep(url);
    }
    if lower.starts_with("data:") {
        return if is_allowed_data_image(src) {
            ImgSrc::Keep(src.to_owned())
        } else {
            ImgSrc::Remove
        };
    }
    // Only https: may load. Nearly every server offers it, so an address
    // without encryption is tried with it.
    let rest = ["https://", "http://", "//"]
        .iter()
        .find(|start| lower.starts_with(**start))
        .and_then(|start| src.get(start.len()..));
    match rest {
        // javascript:, relative, ...
        None => ImgSrc::Remove,
        Some(rest) if opts.remote_images_allowed => ImgSrc::Keep(format!("https://{rest}")),
        Some(_) => {
            counters.blocked += 1;
            ImgSrc::Blocked
        }
    }
}

fn is_remote(src: &str) -> bool {
    let src = src.trim().to_lowercase();
    !src.is_empty() && !src.starts_with("cid:") && !src.starts_with("data:")
}

/// Sanitizes an `<img>`. Returns false when the whole image is dropped
/// (tracking pixel).
fn sanitize_img(
    attrs: &RefCell<Vec<Attribute>>,
    opts: &SanitizeOptions,
    counters: &mut Counters,
) -> bool {
    let src = attr_value(attrs, "src").unwrap_or_default();
    attrs.borrow_mut().retain(|attr| {
        let name = attr.name.local.to_lowercase();
        name != "data-blocked"
    });
    sanitize_attributes(attrs, opts, counters);

    let size = image_size(
        attr_value(attrs, "width").as_deref(),
        attr_value(attrs, "height").as_deref(),
        attr_value(attrs, "style").as_deref(),
    );
    // Tracking pixels never load, even when remote images are allowed, and
    // never count as blocked.
    let decision = match size {
        ImageSize::Pixel | ImageSize::Spacer if is_remote(&src) => {
            counters.tracking += 1;
            if size == ImageSize::Pixel {
                return false;
            }
            ImgSrc::Keep(EMPTY_IMAGE.to_owned())
        }
        _ => resolve_image(&src, opts, counters),
    };
    let (name, value) = match decision {
        ImgSrc::Keep(url) => ("src", url),
        ImgSrc::Remove => return true,
        ImgSrc::Blocked => ("data-blocked", "1".to_owned()),
    };
    attrs.borrow_mut().push(Attribute {
        name: QualName::new(None, ns!(), name.into()),
        value: value.into(),
    });
    true
}

/// Finds the first `<body>` element in the parsed document (iterative to avoid
/// unbounded recursion on adversarially deep trees).
fn find_body(node: &Handle) -> Option<Handle> {
    let mut stack: Vec<Handle> = vec![node.clone()];
    while let Some(current) = stack.pop() {
        if let NodeData::Element { name, .. } = &current.data
            && name.local.eq_str_ignore_ascii_case("body")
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

/// The sanitized attributes of `<body>` as HTML, and its `style` apart.
fn body_attributes(body: &Handle) -> (String, String) {
    let NodeData::Element { attrs, .. } = &body.data else {
        return Default::default();
    };
    let (mut html, mut style) = (String::new(), String::new());
    for attr in attrs.borrow().iter() {
        if attr.name.local.eq_str_ignore_ascii_case("style") {
            style = attr.value.to_string();
        } else if attr
            .name
            .local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            html.push_str(&format!(" {}=\"{}\"", attr.name.local, escape(&attr.value)));
        }
    }
    (html, style)
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Parses a mail and leaves what is safe. The tree lives as long as the
/// document, which comes back with its `<body>`.
fn clean_body(html: &str, opts: &SanitizeOptions) -> Result<(RcDom, Handle, Counters), AppError> {
    if html.len() > MAX_OUTPUT_BYTES {
        return Err(AppError::InvalidInput);
    }
    let dom = html5ever::parse_document(RcDom::default(), Default::default()).one(html);
    let mut counters = Counters::default();
    sanitize_node(&dom.document, opts, &mut counters, 0);
    let body = find_body(&dom.document).ok_or(AppError::InvalidInput)?;
    Ok((dom, body, counters))
}

/// What stands inside of an element. The default options of the serializer
/// leave the element itself out.
fn inner_html(node: &Handle) -> Result<String, AppError> {
    let mut bytes: Vec<u8> = Vec::new();
    html5ever::serialize(
        &mut bytes,
        &SerializableHandle::from(node.clone()),
        Default::default(),
    )
    .map_err(|_| AppError::InvalidInput)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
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
        let (dom, body, counters) = clean_body(html, opts)?;
        let content = inner_html(&body)?;
        let (body_attributes, body_style) = body_attributes(&body);
        let size = content.len() + counters.style_sheet.len() + body_attributes.len();
        if size > MAX_OUTPUT_BYTES + counters.cid_output_bytes {
            return Err(AppError::InvalidInput);
        }
        Ok(SanitizedMailHtml {
            html: content,
            style_sheet: counters.style_sheet,
            body_attributes,
            body_style,
            standards_mode: dom.quirks_mode.get() == QuirksMode::NoQuirks,
            blocked_remote_images: counters.blocked,
            stripped_tracking_pixels: counters.tracking,
        })
    }

    /// Fail-closed default: no remote images, no inline cid images.
    pub fn sanitize(&self, untrusted_html: &str) -> Result<String, AppError> {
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
/// `:where` counts less than any rule of the mail. The colors stand on `html`,
/// so that the attributes of `<body>` can change them.
fn frame_css(text_px: f64) -> String {
    let template = "\
:where(html){font:__PX__px/1.625 Newsreader,Georgia,serif;color:#26221a;background:#ffffff;overflow-wrap:break-word}
:where(body){margin:0;padding:16px 20px}
:where(a){color:#1d4ed8;text-decoration:underline}
:where(img){max-width:100%}
:where(td img[width]){max-width:none}
:where(img[data-blocked]){outline:1px dashed #d4d4d4;outline-offset:-1px;background:#f5f5f5;font-size:12px;line-height:1.4;vertical-align:bottom;overflow:hidden}
:where(img[data-blocked]:not([width],[height])){display:inline-block;min-width:24px;min-height:24px}
";
    template.replace("__PX__", &text_px.to_string())
}

/// The view is as high as the mail, so the mail must not take its height from
/// the view. As the last inline declarations these win over every rule.
const HTML_STYLE: &str = "display:flow-root!important;position:static!important;height:auto!important;\
min-height:0!important;max-height:none!important;overflow-x:auto!important;\
overflow-y:hidden!important;color-scheme:light!important";
const BODY_STYLE: &str = "display:flow-root!important;position:static!important;height:auto!important;\
min-height:0!important;max-height:none!important;overflow:visible!important";

/// Builds the srcdoc document for the sandboxed mail iframe. `text_scale`
/// scales text the mail does not size itself.
pub fn build_mail_srcdoc(
    mail: &SanitizedMailHtml,
    remote_allowed: bool,
    text_scale: f32,
) -> String {
    let scale = if text_scale.is_finite() && text_scale > 0.0 {
        f64::from(text_scale)
    } else {
        1.0
    };
    let text_px = (15.0 * scale * 10.0).round() / 10.0;
    let doctype = if mail.standards_mode {
        "<!doctype html>"
    } else {
        // Without any, `<body>` would be as high as the view.
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">"
    };
    format!(
        "{doctype}<html style=\"{HTML_STYLE}\"><head><meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">\n<style>{}</style><style>{}</style></head><body{} style=\"{};{BODY_STYLE}\">{}</body></html>",
        mail_frame_csp(remote_allowed),
        frame_css(text_px),
        mail.style_sheet,
        mail.body_attributes,
        escape(&mail.body_style),
        mail.html
    )
}

#[cfg(test)]
mod tests;
