//! Which attached files a click shows, without saving them first.

/// How the content of a file must start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Start {
    Pdf,
    Rtf,
    /// Office files up to 2003.
    OldOffice,
    /// Newer office files are ZIP archives.
    Zip,
    Any,
}

/// A kind of file that the preview may show.
///
/// The system picks the program that draws a preview by the extension. So this
/// is a list of what is allowed, and all others are only saved. Left out on
/// purpose: web pages, SVG pictures, mails and videos, because they can load
/// something from the internet and so tell the sender that they were opened.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreviewFormat {
    extension: &'static str,
    start: Start,
}

const FORMATS: &[(&str, Start)] = &[
    ("pdf", Start::Pdf),
    ("rtf", Start::Rtf),
    ("doc", Start::OldOffice),
    ("xls", Start::OldOffice),
    ("ppt", Start::OldOffice),
    ("docx", Start::Zip),
    ("docm", Start::Zip),
    ("dotx", Start::Zip),
    ("xlsx", Start::Zip),
    ("xlsm", Start::Zip),
    ("pptx", Start::Zip),
    ("pptm", Start::Zip),
    ("ppsx", Start::Zip),
    ("odt", Start::Zip),
    ("pages", Start::Zip),
    ("numbers", Start::Zip),
    ("key", Start::Zip),
    ("png", Start::Any),
    ("jpg", Start::Any),
    ("jpeg", Start::Any),
    ("gif", Start::Any),
    ("webp", Start::Any),
    ("heic", Start::Any),
    ("heif", Start::Any),
    ("tif", Start::Any),
    ("tiff", Start::Any),
    ("bmp", Start::Any),
    ("txt", Start::Any),
    ("csv", Start::Any),
    ("tsv", Start::Any),
    ("log", Start::Any),
    ("json", Start::Any),
    ("mp3", Start::Any),
    ("wav", Start::Any),
];

/// For files whose name does not say what they are.
const MIME_TYPES: &[(&str, &str)] = &[
    ("application/pdf", "pdf"),
    ("application/x-pdf", "pdf"),
    ("application/rtf", "rtf"),
    ("text/rtf", "rtf"),
    ("application/msword", "doc"),
    ("application/vnd.ms-excel", "xls"),
    ("application/vnd.ms-powerpoint", "ppt"),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "docx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xlsx",
    ),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "pptx",
    ),
    ("application/vnd.oasis.opendocument.text", "odt"),
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
    ("image/heic", "heic"),
    ("image/tiff", "tiff"),
    ("image/bmp", "bmp"),
    ("text/plain", "txt"),
    ("text/csv", "csv"),
    ("audio/mpeg", "mp3"),
    ("audio/wav", "wav"),
];

impl PreviewFormat {
    /// `None` for files that are only saved. The name counts more than the
    /// type, as in [`crate::FileKind::of`].
    pub fn of(mime_type: Option<&str>, filename: Option<&str>) -> Option<Self> {
        let by_name = filename
            .and_then(|name| name.trim().rsplit_once('.'))
            .and_then(|(_, extension)| Self::with_extension(extension));
        by_name.or_else(|| {
            let mime_type = mime_type?.trim();
            let (_, extension) = MIME_TYPES
                .iter()
                .find(|(known, _)| known.eq_ignore_ascii_case(mime_type))?;
            Self::with_extension(extension)
        })
    }

    fn with_extension(extension: &str) -> Option<Self> {
        FORMATS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(extension))
            .map(|&(extension, start)| Self { extension, start })
    }

    /// Whether the content is what the name promises. A web page that calls
    /// itself `offer.doc` would be shown as a web page.
    pub fn fits(self, content: &[u8]) -> bool {
        match self.start {
            // Some programs write a few bytes in front.
            Start::Pdf => content
                .get(..content.len().min(1024))
                .is_some_and(|head| head.windows(5).any(|bytes| bytes == b"%PDF-")),
            Start::Rtf => content.starts_with(b"{\\rtf"),
            Start::OldOffice => content.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
            Start::Zip => content.starts_with(b"PK\x03\x04"),
            Start::Any => true,
        }
    }

    /// The name with an extension that makes the system treat the file as this
    /// format.
    pub fn name(self, filename: &str) -> String {
        let extension = filename.rsplit_once('.').map(|(_, extension)| extension);
        if extension.is_some_and(|known| known.eq_ignore_ascii_case(self.extension)) {
            filename.to_owned()
        } else {
            format!("{filename}.{}", self.extension)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown_as(mime_type: &str, filename: &str) -> Option<String> {
        PreviewFormat::of(Some(mime_type), Some(filename)).map(|format| format.name(filename))
    }

    #[test]
    fn the_name_decides_and_the_type_helps_out() {
        let any = "application/octet-stream";
        assert_eq!(
            shown_as(any, "Rechnung.PDF").as_deref(),
            Some("Rechnung.PDF")
        );
        assert_eq!(
            shown_as("application/pdf", "scan").as_deref(),
            Some("scan.pdf")
        );
        assert_eq!(
            shown_as("IMAGE/JPEG", "photo 1.2").as_deref(),
            Some("photo 1.2.jpg")
        );
        assert_eq!(shown_as(any, "scan"), None);
        assert!(PreviewFormat::of(None, None).is_none());
    }

    #[test]
    fn what_can_run_or_load_something_is_only_saved() {
        for name in [
            "page.html",
            "page.htm",
            "logo.svg",
            "mail.eml",
            "page.webarchive",
            "link.webloc",
            "link.url",
            "film.mov",
            "film.mp4",
            "app.zip",
            "setup.exe",
            "setup.pkg",
            "disk.dmg",
            "run.command",
            "invoice.pdf.exe",
            "list.m3u8",
            "scene.usdz",
            "invite.ics",
        ] {
            assert_eq!(shown_as("application/octet-stream", name), None, "{name}");
        }
        // Even if the sender calls it something else, it is not run.
        assert_eq!(
            shown_as("application/pdf", "setup.command").as_deref(),
            Some("setup.command.pdf")
        );
        assert_eq!(
            shown_as("text/plain", "a.html").as_deref(),
            Some("a.html.txt")
        );
    }

    #[test]
    fn the_content_must_be_what_the_name_says() {
        let fits = |name, content: &[u8]| {
            PreviewFormat::of(None, Some(name)).is_some_and(|format| format.fits(content))
        };
        let page = b"<html><img src=https://example.com/seen.png></html>";
        for name in ["a.pdf", "a.rtf", "a.doc", "a.xls", "a.docx", "a.odt"] {
            assert!(!fits(name, page), "{name}");
            assert!(!fits(name, b""), "{name}");
        }
        assert!(fits("a.pdf", b"%PDF-1.7"));
        assert!(fits("a.pdf", b"\n\n%PDF-1.4 and more"));
        assert!(!fits("a.pdf", &[&[b' '; 2000][..], b"%PDF-1.4"].concat()));
        assert!(fits("a.rtf", b"{\\rtf1 text}"));
        assert!(fits("a.doc", b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1rest"));
        assert!(fits("a.xlsx", b"PK\x03\x04rest"));
        assert!(fits("a.txt", page));
    }

    #[test]
    fn every_type_leads_to_a_format() {
        for (mime_type, _) in MIME_TYPES {
            assert!(
                PreviewFormat::of(Some(mime_type), None).is_some(),
                "{mime_type}"
            );
        }
    }
}
