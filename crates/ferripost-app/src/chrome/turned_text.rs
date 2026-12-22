//! Text turned by 90°, for the folded side columns.
//!
//! GPUI cannot turn text, but it can draw an SVG file. The text to draw is
//! part of the path of such a file, and [`TurnedText`] writes the file when
//! GPUI asks for it.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, IntoElement, SharedString, Styled, px, svg};

const FOLDER: &str = "turned-text/";
const FONT_SIZE: f32 = 13.;
const LINE: f32 = 16.;

/// The app's asset source. It only knows turned text.
pub struct TurnedText;

impl AssetSource for TurnedText {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(path
            .strip_prefix(FOLDER)
            .map(|text| Cow::Owned(document(text).into_bytes())))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// `text`, read from top to bottom.
pub fn turned_text(text: &str, color: impl Into<Hsla>) -> impl IntoElement {
    svg()
        .path(format!("{FOLDER}{text}"))
        .flex_none()
        .w(px(LINE))
        .h(px(length(text)))
        .text_color(color.into())
}

/// Room for the text. It starts at the top, so spare room does not show.
fn length(text: &str) -> f32 {
    text.chars().count() as f32 * FONT_SIZE * 0.8
}

fn document(text: &str) -> String {
    let length = length(text);
    let text = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{LINE}" height="{length}"><text transform="translate(3.5 0) rotate(90)" font-family="Inter, Helvetica Neue, Helvetica, Arial, sans-serif" font-weight="500" font-size="{FONT_SIZE}">{text}</text></svg>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_holds_the_text_and_other_paths_are_unknown() {
        let file = TurnedText.load("turned-text/A & <B>").expect("load");
        let file = String::from_utf8(file.expect("a file").into_owned()).expect("text");
        assert!(file.contains(">A &amp; &lt;B&gt;</text>"), "{file}");
        assert!(TurnedText.load("icons/a.svg").expect("load").is_none());
    }
}
