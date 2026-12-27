//! The signature of a mail: what is sent, and the same drawn in the app.
//!
//! A built signature and plain text are drawn natively. Own HTML is shown by
//! the same view as the mails in the reader.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use ferripost_core::i18n::StringKey;
use ferripost_core::{
    SIGNATURE_GAP, SIGNATURE_IMAGE_BORDER, SIGNATURE_MUTED, SIGNATURE_RULE_WIDTH, SIGNATURE_STRONG,
    SignatureColumn, SignatureConfig, SignatureFont, SignatureImagePos, SignatureImageShape,
    SignatureInk, SignatureLine, SignatureMode, contained, decode_data_uri, escape_html,
    fit_signature_image, is_signature_html, render_signature_html, render_signature_text,
    signature_layout,
};
use ferripost_security::{InlineImage, MailHtmlSanitizer, PortableHtml};
use gpui::{
    AnyElement, App, Div, Entity, FontStyle, FontWeight, HighlightStyle, Image, ImageFormat,
    ObjectFit, SharedString, StyledText, Window, div, img, prelude::*, px, relative, rems, rgb,
};

use super::ComposerEnv;
use crate::reader::{MailFrameConfig, MailFrameInput, MailFrameView, ReaderEnv};
use crate::theme::{Palette, contrast, parse_hex_color};
use crate::type_scale::{LETTER_FONT, LETTER_SERIF_FONT, ROOT_FONT_SIZE, TypeScale as _};

/// The signature of an account, ready to be sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Signature {
    config: SignatureConfig,
    /// What the own HTML comes to. `None` for text and for the builder.
    own: Option<PortableHtml>,
}

impl Signature {
    pub fn new(config: SignatureConfig) -> Self {
        let own = (config.mode == SignatureMode::Own && is_signature_html(&config.own))
            .then(|| portable(&config));
        Self { config, own }
    }

    pub fn config(&self) -> &SignatureConfig {
        &self.config
    }

    /// The own signature if it is HTML.
    pub fn own_html(&self) -> Option<&PortableHtml> {
        self.own.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        match &self.own {
            Some(own) => own.html.is_empty(),
            None => self.config.is_empty(),
        }
    }

    pub fn text(&self) -> String {
        match (&self.own, self.config.mode) {
            (Some(own), _) => own.text.clone(),
            (None, SignatureMode::Own) => self.config.own.trim().to_owned(),
            (None, SignatureMode::Builder) => render_signature_text(&self.config),
        }
    }

    pub fn html(&self) -> String {
        match (&self.own, self.config.mode) {
            (Some(own), _) => format!("<div style=\"margin-top:14px\">{}</div>", own.html),
            (None, SignatureMode::Own) => {
                let lines: Vec<_> = self.config.own.trim().lines().map(escape_html).collect();
                format!(
                    "<div style=\"margin-top:14px\">{}</div>",
                    lines.join("<br>")
                )
            }
            (None, SignatureMode::Builder) => render_signature_html(&self.config, None),
        }
    }
}

/// Cleans the own HTML. What can't be read goes out as its bare text.
fn portable(config: &SignatureConfig) -> PortableHtml {
    let images: HashMap<String, InlineImage> = config
        .own_images
        .iter()
        .filter_map(|(name, uri)| {
            let (mime_type, bytes) = decode_data_uri(uri)?;
            Some((name.clone(), InlineImage { mime_type, bytes }))
        })
        .collect();
    let clean = contained(|| MailHtmlSanitizer::new().portable(&config.own, images));
    clean.and_then(Result::ok).unwrap_or_else(|| {
        let text = super::html_to_plain_text(&config.own);
        PortableHtml {
            html: escape_html(&text).replace('\n', "<br>"),
            text,
            ..PortableHtml::default()
        }
    })
}

/// Appends the signature to the mail body exactly once, with a readable gap.
pub fn append_signature_text(body: &str, signature: &str) -> String {
    let content = body.trim_end();
    let clean = signature.trim();
    if clean.is_empty() || content == clean || content.ends_with(&format!("\n{clean}")) {
        return content.to_owned();
    }
    if content.is_empty() {
        clean.to_owned()
    } else {
        format!("{content}\n\n{clean}")
    }
}

/// The colors a signature is drawn with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SignatureColors {
    strong: u32,
    muted: u32,
    accent: u32,
    image_border: u32,
}

/// The sheet that recipients read on.
pub const SHEET: u32 = 0xffffff;

impl SignatureColors {
    /// As recipients see it, on the white sheet of a mail.
    pub fn sent(config: &SignatureConfig) -> Self {
        let color = |hex| parse_hex_color(hex).unwrap_or_default();
        Self {
            strong: color(SIGNATURE_STRONG),
            muted: color(SIGNATURE_MUTED),
            accent: color(config.accent.as_deref().unwrap_or(SIGNATURE_STRONG)),
            image_border: color(SIGNATURE_IMAGE_BORDER),
        }
    }

    /// Below the text of a mail that is being written, in any theme.
    fn written(config: &SignatureConfig, p: &Palette) -> Self {
        let accent = config.accent.as_deref().and_then(parse_hex_color);
        Self {
            strong: p.text,
            muted: p.text2,
            accent: accent.map_or(p.text, |accent| readable(accent, p.text, p.content)),
            image_border: p.border,
        }
    }
}

/// Moves a color towards the one of the text until it can be read.
fn readable(color: u32, text: u32, background: u32) -> u32 {
    let mix = |step: u32| {
        [16, 8, 0].iter().fold(0, |mixed, shift| {
            let part = |color: u32| (color >> shift) & 255;
            mixed | (((part(color) * (8 - step) + part(text) * step) / 8) << shift)
        })
    };
    (0..8)
        .map(mix)
        .find(|color| contrast(*color, background) >= 4.5)
        .unwrap_or(text)
}

type PickImage = Rc<dyn Fn(&mut Window, &mut App)>;

/// A signature as it is shown in the app.
pub struct SignatureView {
    signature: Signature,
    picture: Option<Arc<Image>>,
    /// The mail view for own HTML.
    frame: Option<Entity<MailFrameView>>,
}

impl SignatureView {
    pub fn new(env: ComposerEnv, signature: Signature, cx: &mut App) -> Self {
        let config = &signature.config;
        let picture = (config.mode == SignatureMode::Builder && config.img)
            .then_some(config.img_data.as_deref())
            .flatten()
            .and_then(decode_data_uri)
            .and_then(|(mime, bytes)| {
                let format = ImageFormat::from_mime_type(&mime)?;
                Some(Arc::new(Image::from_bytes(format, bytes)))
            });
        let frame = signature.own.as_ref().map(|own| {
            let env = ReaderEnv::new(env.theme, env.mode, env.language);
            let input = MailFrameInput {
                config: MailFrameConfig {
                    // The user chose these images, and every recipient will
                    // load them.
                    remote_allowed: true,
                    ..MailFrameConfig::default()
                },
                ..MailFrameInput::new(own.html.clone())
            };
            cx.new(|cx| MailFrameView::new(env, input, cx))
        });
        Self {
            signature,
            picture,
            frame,
        }
    }

    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Below a mail that is being written.
    pub fn in_composer(&self, env: ComposerEnv) -> AnyElement {
        let colors = SignatureColors::written(&self.signature.config, env.palette());
        self.draw(env, colors, "", None)
    }

    /// As recipients see it. Blocks without a text have a mark, and a click on
    /// the image or its place calls `pick`.
    pub fn as_sent(
        &self,
        env: ComposerEnv,
        pick: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let colors = SignatureColors::sent(&self.signature.config);
        self.draw(env, colors, "···", Some(Rc::new(pick)))
    }

    fn draw(
        &self,
        env: ComposerEnv,
        colors: SignatureColors,
        placeholder: &str,
        pick: Option<PickImage>,
    ) -> AnyElement {
        if let Some(frame) = &self.frame {
            return div().w_full().child(frame.clone()).into_any_element();
        }
        let config = &self.signature.config;
        let root = div()
            .debug_selector(|| "signature-content".into())
            .flex()
            .min_w_0()
            .line_height(relative(1.5))
            .font_family(match config.font {
                SignatureFont::Serif if config.mode == SignatureMode::Builder => LETTER_SERIF_FONT,
                _ => LETTER_FONT,
            });
        if config.mode == SignatureMode::Own {
            let lines = config.own.trim().lines().map(|line| {
                let line = line.trim_end();
                // An empty line keeps its height.
                let line = if line.is_empty() { "\u{a0}" } else { line };
                div().child(line.to_owned())
            });
            return root
                .flex_col()
                .fs_base()
                .text_color(rgb(colors.strong))
                .children(lines)
                .into_any_element();
        }
        let gap = px(SIGNATURE_GAP as f32);
        let columns = signature_layout(config, placeholder);
        let single = columns.len() == 1;
        let columns = columns
            .iter()
            .filter(|column| !column.lines.is_empty())
            .map(|column| draw_column(column, single, colors));
        let text = div()
            .debug_selector(|| "signature-blocks".into())
            .flex()
            .min_w_0()
            .gap(gap)
            .children(columns);
        let image = (self.picture.is_some() || config.img && pick.is_some())
            .then(|| self.image(env, colors, pick));
        match config.img_pos {
            SignatureImagePos::Left => root.gap(gap).items_start().children(image).child(text),
            SignatureImagePos::Top => root.flex_col().gap(px(10.)).children(image).child(text),
            SignatureImagePos::Bottom => root.flex_col().gap(px(10.)).child(text).children(image),
        }
        .into_any_element()
    }

    fn image(
        &self,
        env: ComposerEnv,
        colors: SignatureColors,
        pick: Option<PickImage>,
    ) -> AnyElement {
        let config = &self.signature.config;
        let layout = fit_signature_image(
            config.img_width,
            config.img_height,
            config.img_shape,
            config.img_padding,
        );
        let background = config.img_background.as_deref().and_then(parse_hex_color);
        let frame = div()
            .debug_selector(|| "signature-image".into())
            .flex_none()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .map(|el| match config.img_shape {
                SignatureImageShape::Circle => el.rounded_full(),
                SignatureImageShape::Rounded => el.rounded(px(10.)),
                SignatureImageShape::Rect => el,
            })
            .border_color(rgb(colors.image_border))
            .when_some(background, |el, color| el.bg(rgb(color)));
        let frame = match &self.picture {
            Some(picture) => frame
                .w(px(layout.width as f32))
                .h(px(layout.height as f32))
                .p(px(layout.padding as f32))
                .when(config.img_border, |el| el.border_1())
                .child(
                    div()
                        .debug_selector(|| "signature-image-has-bytes".into())
                        .size_full()
                        .child(
                            img(Arc::clone(picture))
                                .size_full()
                                .object_fit(if layout.cover {
                                    ObjectFit::Cover
                                } else {
                                    ObjectFit::Contain
                                })
                                .when(layout.cover, |el| el.rounded_full()),
                        ),
                ),
            // The place for an image that was not chosen yet.
            None => frame
                .size(px(64.))
                .border_1()
                .border_dashed()
                .fs_xs()
                .text_color(rgb(colors.muted))
                .child(env.t(StringKey::SigBlockImg)),
        };
        match pick {
            Some(pick) => frame
                .id("signature-image-pick")
                .cursor_pointer()
                .on_click(move |_, window, cx| pick(window, cx))
                .into_any_element(),
            None => frame.into_any_element(),
        }
    }
}

fn draw_column(column: &SignatureColumn, single: bool, colors: SignatureColors) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .when(column.edge > 0, |el| {
            el.pl(px(SIGNATURE_GAP as f32))
                .border_color(rgb(colors.accent))
                .map(|el| match column.edge {
                    1 => el.border_l_1(),
                    _ => el.border_l_3(),
                })
        })
        .children(
            column
                .lines
                .iter()
                .map(|line| draw_line(line, single, colors)),
        )
}

fn draw_line(line: &SignatureLine, single: bool, colors: SignatureColors) -> Div {
    let SignatureLine::Text { size, spans } = line else {
        return div()
            .debug_selector(|| "signature-rule".into())
            .when(single, |el| el.w(px(SIGNATURE_RULE_WIDTH as f32)))
            .max_w_full()
            .h(px(1.))
            .my(px(7.))
            .bg(rgb(colors.accent));
    };
    let mut text = String::new();
    let mut marks = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        let color = match span.ink {
            SignatureInk::Strong => colors.strong,
            SignatureInk::Muted => colors.muted,
            SignatureInk::Accent => colors.accent,
        };
        marks.push((
            start..text.len(),
            HighlightStyle {
                color: Some(rgb(color).into()),
                font_weight: span.bold.then_some(FontWeight::SEMIBOLD),
                font_style: span.italic.then_some(FontStyle::Italic),
                ..HighlightStyle::default()
            },
        ));
    }
    div()
        .debug_selector(|| "signature-line".into())
        .text_size(rems(*size as f32 / ROOT_FONT_SIZE))
        .child(StyledText::new(SharedString::from(text)).with_highlights(marks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::{Language, SignatureDesign};
    use gpui::TestAppContext;

    struct Shown(ComposerEnv, SignatureView);

    impl gpui::Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.1.in_composer(self.0))
                .child(self.1.as_sent(self.0, |_, _| {}))
        }
    }

    fn built(design: SignatureDesign) -> SignatureConfig {
        let raw = r##"{"blocks":["name","title","rule","phone","website"],
            "values":{"name":"Lena","title":"Editor","phone":"+1 202 555 0142","website":"lena.example"},
            "img":true,"imgData":"data:image/png;base64,iVBORw0KGgo=","accent":"#1f5f6b"}"##;
        let mut config = ferripost_core::parse_signature_config(raw).expect("config");
        config.design = design;
        config
    }

    fn own(source: &str) -> Signature {
        Signature::new(SignatureConfig {
            mode: SignatureMode::Own,
            own: source.to_owned(),
            own_images: [(
                "image1".to_owned(),
                "data:image/png;base64,iVBORw0KGgo=".to_owned(),
            )]
            .into(),
            ..built(SignatureDesign::Classic)
        })
    }

    #[test]
    fn the_signature_is_appended_once() {
        let signature = Signature::new(built(SignatureDesign::Accent)).text();
        assert_eq!(signature, "Lena\nEditor\n—\n+1 202 555 0142\nlena.example");
        let body = format!("Hallo\n\n{signature}");
        assert_eq!(append_signature_text("Hallo", &signature), body);
        assert_eq!(append_signature_text(&body, &signature), body);
        assert_eq!(append_signature_text("Hallo  ", ""), "Hallo");
        assert_eq!(append_signature_text("", &signature), signature);
    }

    #[test]
    fn own_text_stays_text() {
        let signature = own("Best,\n\nLena <lena@x.example>\n");
        assert!(signature.own_html().is_none());
        assert_eq!(signature.text(), "Best,\n\nLena <lena@x.example>");
        assert_eq!(
            signature.html(),
            "<div style=\"margin-top:14px\">Best,<br><br>Lena &lt;lena@x.example&gt;</div>"
        );
        assert!(own("  \n").is_empty());
    }

    #[test]
    fn own_html_is_clean_and_has_its_images() {
        let signature =
            own("<style>b{color:red}</style><b onclick=x>Lena</b><br><img src=\"cid:image1\">");
        assert_eq!(signature.text(), "Lena");
        let html = signature.html();
        assert!(html.contains("<b style=\"color:red\">Lena</b>"), "{html}");
        assert!(html.contains("src=\"data:image/png;base64,iVBORw0KGgo=\""));
        assert!(!html.contains("onclick"));
        assert!(own("<p></p><script>x</script>").text().is_empty());
    }

    #[test]
    fn the_accent_can_be_read_in_every_theme() {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let p = theme.palette(mode);
                for accent in ferripost_core::SIGNATURE_ACCENTS.iter().flatten() {
                    let accent = parse_hex_color(accent).expect("color");
                    let shown = readable(accent, p.text, p.content);
                    assert!(contrast(shown, p.content) >= 4.5, "{theme:?} {mode:?}");
                }
            }
        }
    }

    #[gpui::test]
    fn every_kind_is_drawn(cx: &mut TestAppContext) {
        use SignatureDesign::{Accent, Classic, Columns, Compact};
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::En);
        for design in [Classic, Accent, Compact, Columns] {
            let signature = Signature::new(built(design));
            let (_, cx) =
                cx.add_window_view(|_, cx| Shown(env, SignatureView::new(env, signature, cx)));
            cx.run_until_parked();
            for part in [
                "signature-content",
                "signature-image-has-bytes",
                "signature-line",
                "signature-rule",
            ] {
                assert!(cx.debug_bounds(part).is_some(), "{design:?} {part}");
            }
        }
        for (source, part) in [
            ("Lena", "signature-content"),
            ("<b>Lena</b>", "mail-webview-host"),
        ] {
            let signature = own(source);
            let (_, cx) =
                cx.add_window_view(|_, cx| Shown(env, SignatureView::new(env, signature, cx)));
            cx.run_until_parked();
            assert!(cx.debug_bounds(part).is_some(), "{source}");
        }
    }
}
