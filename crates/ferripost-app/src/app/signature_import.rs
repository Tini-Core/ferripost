//! Takes over a signature from another program: from the clipboard or a file.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{
    MAX_IMAGE_DATA_URI_CHARS, MAX_OWN_IMAGES_CHARS, MAX_OWN_SIGNATURE_CHARS, contained,
    decode_data_uri, is_signature_html,
};
use ferripost_security::MailHtmlSanitizer;
use gpui::{App, Context};

use super::signature_image::fit_picture;
use crate::shell::Shell;

/// A file beyond this is no signature.
const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;

/// An own signature, small enough to be kept.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ImportedSignature {
    /// Text, or HTML that names its images `cid:image1` and so on.
    pub source: String,
    pub images: BTreeMap<String, String>,
    /// Images that the source only points to, on another computer or in
    /// another program.
    pub missing_images: usize,
}

/// Cleans a signature and makes its images small enough. The error says why
/// it can't be used.
pub(super) fn import_signature(source: &str) -> Result<ImportedSignature, StringKey> {
    let imported = if is_signature_html(source) {
        contained(|| import_html(source)).ok_or(StringKey::SigOwnUnreadable)??
    } else {
        ImportedSignature {
            source: source.trim().to_owned(),
            ..ImportedSignature::default()
        }
    };
    if imported.source.is_empty() {
        return Err(StringKey::SigOwnNothing);
    }
    if imported.source.chars().count() > MAX_OWN_SIGNATURE_CHARS {
        return Err(StringKey::SigOwnTooLong);
    }
    Ok(imported)
}

fn import_html(source: &str) -> Result<ImportedSignature, StringKey> {
    let clean = MailHtmlSanitizer::new()
        .portable(source, HashMap::new())
        .map_err(|_| StringKey::SigOwnUnreadable)?;
    if clean.text.is_empty() && !clean.html.contains("<img") {
        return Err(StringKey::SigOwnNothing);
    }
    let mut imported = ImportedSignature {
        missing_images: clean.missing_images,
        ..ImportedSignature::default()
    };
    // The cleaned HTML writes every address in this way.
    const START: &str = "src=\"data:image/";
    let count = clean.html.matches(START).count().max(1);
    let room = (MAX_OWN_IMAGES_CHARS / count).min(MAX_IMAGE_DATA_URI_CHARS);
    let mut rest = clean.html.as_str();
    while let Some((before, after)) = rest.split_once(START) {
        let Some((image, after)) = after.split_once('"') else {
            break;
        };
        imported.source.push_str(before);
        let tag = &before[before.rfind('<').unwrap_or(0)..];
        let sized = ["width", "height"].iter().any(|size| tag.contains(size));
        match fit_image(&format!("data:image/{image}"), room) {
            Some((uri, width)) => {
                let name = format!("image{}", imported.images.len() + 1);
                imported.source.push_str(&format!("src=\"cid:{name}\""));
                // A smaller file must not make the image smaller.
                if let Some(width) = width.filter(|_| !sized) {
                    imported.source.push_str(&format!(" width=\"{width}\""));
                }
                imported.images.insert(name, uri);
            }
            None => imported.missing_images += 1,
        }
        rest = after;
    }
    imported.source.push_str(rest);
    Ok(imported)
}

/// The image with at most `room` characters, and the width it had if it was
/// made smaller.
fn fit_image(uri: &str, room: usize) -> Option<(String, Option<u32>)> {
    if uri.len() <= room {
        return Some((uri.to_owned(), None));
    }
    let (_, bytes) = decode_data_uri(uri)?;
    let picture = fit_picture(&bytes, room)?;
    Some((picture.data_uri, Some(picture.original_width)))
}

/// What was copied. HTML source is taken as it is, even if an editor copied
/// its colors with it.
fn copied_signature(cx: &App) -> Option<String> {
    let text = cx.read_from_clipboard().and_then(|item| item.text());
    if text.as_deref().is_some_and(is_signature_html) {
        return text;
    }
    ferripost_macos::pasteboard::copied_html().or(text)
}

fn read_text_file(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The text of a file that was chosen as a signature.
fn file_source(bytes: &[u8]) -> Result<String, StringKey> {
    let text = ferripost_search::decode_text(bytes);
    let other_format =
        text.contains('\0') || text.starts_with("{\\rtf") || text.starts_with("%PDF");
    if other_format {
        return Err(StringKey::SigOwnUnreadable);
    }
    Ok(text)
}

impl Shell {
    pub(super) fn paste_signature(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let source = copied_signature(cx).ok_or(StringKey::SigOwnNothing);
        self.import_own_signature(account_id, move || source, cx);
    }

    pub(super) fn pick_signature_file(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let picked = self.services.file_picker().pick_attachments(0, 0);
        if let Some(file) = picked.ok().and_then(|files| files.into_iter().next()) {
            self.import_own_signature(account_id, move || file_source(&file.bytes), cx);
        }
    }

    pub(super) fn read_signature_file(
        &mut self,
        account_id: i64,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let read = move || {
            let bytes = read_text_file(&path).ok_or(StringKey::SigOwnUnreadable)?;
            file_source(&bytes)
        };
        self.import_own_signature(account_id, read, cx);
    }

    /// Replaces the own signature. Large images take a moment.
    fn import_own_signature(
        &mut self,
        account_id: i64,
        read: impl FnOnce() -> Result<String, StringKey> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let import = cx
            .background_executor()
            .spawn(async move { import_signature(&read()?) });
        cx.spawn(async move |shell, cx| {
            let imported = import.await;
            let _ = shell.update(cx, |shell, cx| {
                let imported = match imported {
                    Ok(imported) => imported,
                    Err(why) => return shell.toast_key(why, cx),
                };
                let missing = imported.missing_images;
                shell.settings.update(cx, |view, cx| {
                    view.take_own_signature(account_id.unsigned_abs(), imported, cx);
                });
                if missing > 0 {
                    let lang = shell.state.read(cx).language;
                    let text = fmt(
                        lang,
                        StringKey::SigOwnImagesMissing,
                        &[("n", &missing.to_string())],
                    );
                    let now = chrono::Local::now().timestamp_millis();
                    shell.push_info_toast(text, now, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferripost_core::encode_data_uri;
    use std::io::Cursor;

    fn noise(width: u32, height: u32) -> String {
        let mut seed = 1_u32;
        let picture = image::RgbImage::from_fn(width, height, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_be_bytes();
            image::Rgb([a, b, c])
        });
        let mut bytes = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("png");
        encode_data_uri("image/png", &bytes)
    }

    #[test]
    fn images_move_out_of_the_source_and_shrink() {
        let (large, small) = (noise(600, 300), noise(8, 8));
        let html = format!(
            "<p>Ada</p><img src=\"{large}\"><img width=\"300\" src=\"{large}\"><img src=\"{small}\">\
             <img src=\"file:///logo.png\">"
        );
        let imported = import_signature(&html).expect("signature");
        assert_eq!(imported.missing_images, 1);
        assert_eq!(imported.images.len(), 3);
        let size: usize = imported.images.values().map(String::len).sum();
        assert!(size <= MAX_OWN_IMAGES_CHARS);
        assert_eq!(
            imported.images["image3"], small,
            "small images stay as they are"
        );
        assert!(imported.source.contains("src=\"cid:image1\" width=\"600\""));
        assert!(
            imported
                .source
                .contains("<img width=\"300\" src=\"cid:image2\">")
        );
        assert!(imported.source.contains("<img src=\"cid:image3\">"));
        assert!(!imported.source.contains("data:"));
    }

    #[test]
    fn a_picture_that_is_none_is_missing() {
        let broken = format!(
            "Ada<br><img src=\"data:image/png;base64,{}\">",
            "A".repeat(200_000)
        );
        let imported = import_signature(&broken).expect("signature");
        assert_eq!((imported.missing_images, imported.images.len()), (1, 0));
    }

    #[test]
    fn what_can_not_be_used_says_why() {
        let why = |source: &str| import_signature(source).expect_err("refused");
        assert_eq!(why(" \n "), StringKey::SigOwnNothing);
        assert_eq!(why("<p> </p><script>x</script>"), StringKey::SigOwnNothing);
        let long = "a".repeat(MAX_OWN_SIGNATURE_CHARS + 1);
        assert_eq!(why(&long), StringKey::SigOwnTooLong);
        assert_eq!(
            file_source(b"{\\rtf1 Ada}"),
            Err(StringKey::SigOwnUnreadable)
        );
        assert_eq!(
            file_source(b"\x89PNG\0\0"),
            Err(StringKey::SigOwnUnreadable)
        );
        assert_eq!(file_source(b"Zo\xeb").as_deref(), Ok("Zoë"));
    }

    #[test]
    fn text_is_kept_as_it_is() {
        let imported = import_signature("Ada\n<ada@engine.example>\n").expect("signature");
        assert_eq!(imported.source, "Ada\n<ada@engine.example>");
    }
}
