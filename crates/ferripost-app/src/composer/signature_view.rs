//! Structured email signature.
//!
//! Renders the configured blocks (name, title, studio, claim, rule, contact
//! fields) plus the image with its placement (Left | Top | Bottom) and shape
//! (Circle | Rounded | Rect). Image content travels as raw bytes — never as a
//! base64 data URL.

use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{Context, Image, ImageFormat, ObjectFit, Window, div, img, prelude::*, px, rgb};

use super::ComposerEnv;

fn gpui_image_format(mime_type: &str) -> Option<ImageFormat> {
    match mime_type.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
        "image/webp" => Some(ImageFormat::Webp),
        "image/gif" => Some(ImageFormat::Gif),
        "image/svg+xml" => Some(ImageFormat::Svg),
        "image/bmp" => Some(ImageFormat::Bmp),
        "image/tiff" => Some(ImageFormat::Tiff),
        _ => None,
    }
}

/// Image placement around the signature text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureImagePos {
    Left,
    Top,
    Bottom,
}

/// Image shape.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignatureImageShape {
    Circle,
    Rounded,
    Rect,
}

/// One structured signature block. Contact fields carry their key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignatureBlock {
    Name,
    Title,
    Studio,
    Claim,
    Rule,
    Contact(String),
}

impl SignatureBlock {
    /// The value key of the block (port of the renderer's string keys).
    pub fn key(&self) -> &str {
        match self {
            Self::Name => "name",
            Self::Title => "title",
            Self::Studio => "studio",
            Self::Claim => "claim",
            Self::Rule => "rule",
            Self::Contact(key) => key,
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "name" => Self::Name,
            "title" => Self::Title,
            "studio" => Self::Studio,
            "claim" => Self::Claim,
            "rule" => Self::Rule,
            other => Self::Contact(other.to_owned()),
        }
    }
}

/// The signature image: raw bytes plus layout metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignatureImage {
    pub shape: SignatureImageShape,
    pub pos: SignatureImagePos,
    pub width: u32,
    pub height: u32,
    pub padding: u32,
    pub border: bool,
    /// 24-bit sRGB background; `None` is real transparency.
    pub background: Option<u32>,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// The structured signature configuration (native mirror of `SignatureConfig`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SignatureConfig {
    pub blocks: Vec<SignatureBlock>,
    /// Block key → text.
    pub values: BTreeMap<String, String>,
    pub image: Option<SignatureImage>,
}

/// Validates a `#rrggbb` hex color (port of `signatureImageBackground`).
/// Delegates to the single owner in [`crate::theme::parse_hex_color`].
pub use crate::theme::parse_hex_color;

/// The fitted image layout (port of `fitSignatureImage`): consistent
/// dimensions for the preview and the HTML mail actually sent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SignatureImageLayout {
    pub width: u32,
    pub height: u32,
    pub padding: u32,
    /// `true` = cover (circle), `false` = contain.
    pub cover: bool,
}

pub fn fit_signature_image(image: &SignatureImage) -> SignatureImageLayout {
    let padding = image.padding.min(16);
    if image.shape == SignatureImageShape::Circle {
        return SignatureImageLayout {
            width: 64,
            height: 64,
            padding,
            cover: true,
        };
    }
    let width = if image.width > 0 { image.width } else { 64 };
    let height = if image.height > 0 { image.height } else { 64 };
    let max_content_width = 180_u32.saturating_sub(padding * 2).max(1);
    let max_content_height = 80_u32.saturating_sub(padding * 2).max(1);
    let scale = (max_content_width as f64 / width as f64)
        .min(max_content_height as f64 / height as f64)
        .min(1.0);
    SignatureImageLayout {
        width: ((width as f64 * scale).round() as u32).max(1) + padding * 2,
        height: ((height as f64 * scale).round() as u32).max(1) + padding * 2,
        padding,
        cover: false,
    }
}

/// The signature as plain text (port of `renderSignatureText`): the rule
/// becomes an em dash, empty values are dropped.
pub fn render_signature_text(config: &SignatureConfig) -> String {
    config
        .blocks
        .iter()
        .map(|block| {
            if *block == SignatureBlock::Rule {
                "—".to_owned()
            } else {
                config
                    .values
                    .get(block.key())
                    .map(|value| value.trim().to_owned())
                    .unwrap_or_default()
            }
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<String>>()
        .join("\n")
}

/// Appends the signature to the mail body exactly once, with a readable gap
/// (port of `appendSignatureText`).
pub fn append_signature_text(body: &str, signature: &str) -> String {
    let content = body.trim_end();
    let clean = signature.trim();
    if clean.is_empty() {
        return content.to_owned();
    }
    if content == clean
        || content.ends_with(&format!("\n{clean}"))
        || content.ends_with(&format!("\n\n{clean}"))
    {
        return content.to_owned();
    }
    if content.is_empty() {
        clean.to_owned()
    } else {
        format!("{content}\n\n{clean}")
    }
}

/// Renders the structured signature blocks and the image frame.
pub struct SignatureContent {
    env: ComposerEnv,
    config: SignatureConfig,
}

impl SignatureContent {
    pub fn new(env: ComposerEnv, config: SignatureConfig) -> Self {
        Self { env, config }
    }

    pub fn config(&self) -> &SignatureConfig {
        &self.config
    }

    fn value(&self, block: &SignatureBlock) -> String {
        self.config
            .values
            .get(block.key())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "···".to_owned())
    }

    fn image_frame(&self, p: &crate::theme::Palette) -> gpui::Div {
        let Some(image) = &self.config.image else {
            return div();
        };
        let layout = fit_signature_image(image);
        let has_bytes = !image.bytes.is_empty();
        let decoded_img = if has_bytes {
            gpui_image_format(&image.mime_type)
                .map(|fmt| Arc::new(Image::from_bytes(fmt, image.bytes.clone())))
        } else {
            None
        };
        let byte_count = image.bytes.len();
        let fit = if layout.cover {
            ObjectFit::Cover
        } else {
            ObjectFit::Contain
        };
        div()
            .debug_selector(|| "signature-image".into())
            .flex_none()
            .w(px(layout.width as f32))
            .h(px(layout.height as f32))
            .p(px(layout.padding as f32))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .when(image.shape == SignatureImageShape::Circle, |el| {
                el.rounded_full()
            })
            .when(image.shape == SignatureImageShape::Rounded, |el| {
                el.rounded_md()
            })
            .when(image.border && has_bytes, |el| {
                el.border_1().border_color(rgb(p.border))
            })
            .when(!has_bytes, |el| {
                el.border_dashed()
                    .border_color(rgb(p.border))
                    .bg(rgb(image.background.unwrap_or(p.raised)))
            })
            .when(has_bytes, |el| {
                el.when_some(image.background, |el, bg| el.bg(rgb(bg)))
            })
            .when(has_bytes, |el| {
                if let Some(asset) = decoded_img {
                    el.child(
                        div()
                            .debug_selector(|| "signature-image-has-bytes".into())
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img(asset).size_full().object_fit(fit)),
                    )
                } else {
                    el.child(
                        div()
                            .debug_selector(|| "signature-image-has-bytes".into())
                            .fs_xs()
                            .text_color(rgb(p.text3))
                            .child(format!("{} B", byte_count)),
                    )
                }
            })
            .when(!has_bytes, |el| {
                el.child(
                    div()
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::SigBlockImg)),
                )
            })
    }

    fn text_column(&self, p: &crate::theme::Palette) -> gpui::Div {
        let blocks = self.config.blocks.clone();
        div()
            .debug_selector(|| "signature-blocks".into())
            .flex()
            .flex_col()
            .min_w(px(0.))
            .children(blocks.iter().map(|block| {
                match block {
                    SignatureBlock::Rule => div()
                        .debug_selector(|| "signature-rule".into())
                        .w(px(220.))
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .my_2(),
                    SignatureBlock::Name => div()
                        .debug_selector(|| "signature-name".into())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(self.value(block)),
                    SignatureBlock::Title => div()
                        .debug_selector(|| "signature-title".into())
                        .italic()
                        .fs_md()
                        .text_color(rgb(p.text2))
                        .child(self.value(block)),
                    SignatureBlock::Studio => div()
                        .debug_selector(|| "signature-studio".into())
                        .fs_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(p.text))
                        .child(self.value(block)),
                    SignatureBlock::Claim => div()
                        .debug_selector(|| "signature-claim".into())
                        .italic()
                        .fs_md()
                        .text_color(rgb(p.text2))
                        .child(self.value(block)),
                    SignatureBlock::Contact(_) => div()
                        .debug_selector(|| "signature-contact".into())
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(self.value(block)),
                }
            }))
    }
}

impl SignatureContent {
    /// Renders the signature as an element (also usable without an entity).
    pub fn render_content(&self) -> impl IntoElement {
        let p = self.env.palette();
        let pos = self
            .config
            .image
            .as_ref()
            .map(|image| image.pos)
            .unwrap_or(SignatureImagePos::Top);
        let has_image = self.config.image.is_some();
        let image = self.image_frame(p);
        let text = self.text_column(p);
        let root = div()
            .debug_selector(|| "signature-content".into())
            .flex_none()
            .flex()
            .gap_3()
            .items_start()
            .when(pos == SignatureImagePos::Left, |el| el.flex_row())
            .when(pos != SignatureImagePos::Left, |el| el.flex_col());
        match (has_image, pos) {
            (true, SignatureImagePos::Bottom) => root.child(text).child(image),
            (true, _) => root.child(image).child(text),
            (false, _) => root.child(text),
        }
    }
}

impl gpui::Render for SignatureContent {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.render_content()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn config() -> SignatureConfig {
        let mut values = BTreeMap::new();
        values.insert("name".to_owned(), "Lena Ferripost".to_owned());
        values.insert("title".to_owned(), "Gericht".to_owned());
        values.insert("studio".to_owned(), "Ferripost Studio".to_owned());
        values.insert("claim".to_owned(), "Mail mit Ferris".to_owned());
        values.insert("phone".to_owned(), "+1 202 555 0142".to_owned());
        SignatureConfig {
            blocks: vec![
                SignatureBlock::Name,
                SignatureBlock::Title,
                SignatureBlock::Rule,
                SignatureBlock::Studio,
                SignatureBlock::Claim,
                SignatureBlock::Contact("phone".to_owned()),
            ],
            values,
            image: Some(SignatureImage {
                shape: SignatureImageShape::Rounded,
                pos: SignatureImagePos::Left,
                width: 200,
                height: 100,
                padding: 4,
                border: true,
                background: parse_hex_color("#f4f0fc"),
                mime_type: "image/png".to_owned(),
                bytes: vec![0x89, 0x50, 0x4e, 0x47],
            }),
        }
    }

    #[test]
    fn hex_colors_are_validated() {
        assert_eq!(parse_hex_color("#f4f0fc"), Some(0xf4f0fc));
        assert_eq!(parse_hex_color("#FFF"), None);
        assert_eq!(parse_hex_color("f4f0fc"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
    }

    #[test]
    fn image_layout_fits_the_box() {
        let mut image = config().image.expect("image");
        let layout = fit_signature_image(&image);
        // 200x100 scaled into 172x72 content box (padding 4): scale 0.72.
        assert_eq!(layout.padding, 4);
        assert!(!layout.cover);
        assert!(layout.width <= 180);
        assert!(layout.height <= 80);
        image.shape = SignatureImageShape::Circle;
        let circle = fit_signature_image(&image);
        assert_eq!((circle.width, circle.height), (64, 64));
        assert!(circle.cover);
        image.padding = 99;
        assert_eq!(fit_signature_image(&image).padding, 16);
    }

    #[test]
    fn signature_text_and_append_once() {
        let config = config();
        assert_eq!(
            render_signature_text(&config),
            "Lena Ferripost\nGericht\n—\nFerripost Studio\nMail mit Ferris\n+1 202 555 0142"
        );
        let signature = render_signature_text(&config);
        assert_eq!(
            append_signature_text("Hallo", &signature),
            format!("Hallo\n\n{signature}")
        );
        // Exactly once: an already-present signature is not duplicated.
        let body = format!("Hallo\n\n{signature}");
        assert_eq!(append_signature_text(&body, &signature), body);
        assert_eq!(append_signature_text("Hallo  ", ""), "Hallo");
        assert_eq!(append_signature_text("", &signature), signature);
    }

    #[gpui::test]
    fn signature_renders_blocks_and_image_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::En);
            let (_view, cx) = cx.add_window_view(|_, _| SignatureContent::new(env, config()));
            cx.run_until_parked();
            assert!(cx.debug_bounds("signature-content").is_some());
            assert!(cx.debug_bounds("signature-image").is_some());
            assert!(cx.debug_bounds("signature-name").is_some());
            assert!(cx.debug_bounds("signature-rule").is_some());
            assert!(cx.debug_bounds("signature-contact").is_some());
        }
    }
}
