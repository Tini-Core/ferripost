//! Which attached files hold text that the search can read.

/// A kind of file, by how its text is read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileKind {
    Pdf,
    Word,
    Sheet,
    Slides,
    OpenDocument,
    /// Also electronic invoices such as XRechnung.
    Xml,
    Html,
    Text,
}

impl FileKind {
    const ALL: [Self; 8] = [
        Self::Pdf,
        Self::Word,
        Self::Sheet,
        Self::Slides,
        Self::OpenDocument,
        Self::Xml,
        Self::Html,
        Self::Text,
    ];

    /// `None` for files without readable text, such as pictures. The name
    /// counts more than the type: many programs send everything as
    /// `application/octet-stream`.
    pub fn of(mime_type: Option<&str>, filename: Option<&str>) -> Option<Self> {
        let extension = filename.and_then(|name| name.trim().rsplit_once('.'));
        if let Some((_, extension)) = extension {
            let kind = match extension.to_ascii_lowercase().as_str() {
                "pdf" => Some(Self::Pdf),
                "docx" | "docm" | "dotx" => Some(Self::Word),
                "xlsx" | "xlsm" => Some(Self::Sheet),
                "pptx" | "pptm" | "ppsx" => Some(Self::Slides),
                "odt" | "ods" | "odp" => Some(Self::OpenDocument),
                "xml" => Some(Self::Xml),
                "html" | "htm" => Some(Self::Html),
                "txt" | "csv" | "tsv" | "md" | "markdown" | "log" | "json" | "yaml" | "yml" => {
                    Some(Self::Text)
                }
                _ => None,
            };
            if kind.is_some() {
                return kind;
            }
        }
        let mime_type = mime_type?.trim().to_ascii_lowercase();
        let office = "application/vnd.openxmlformats-officedocument.";
        if let Some(rest) = mime_type.strip_prefix(office) {
            return [
                ("wordprocessingml", Self::Word),
                ("spreadsheetml", Self::Sheet),
                ("presentationml", Self::Slides),
            ]
            .into_iter()
            .find_map(|(prefix, kind)| rest.starts_with(prefix).then_some(kind));
        }
        match mime_type.as_str() {
            "application/pdf" | "application/x-pdf" => Some(Self::Pdf),
            "application/vnd.oasis.opendocument.text"
            | "application/vnd.oasis.opendocument.spreadsheet"
            | "application/vnd.oasis.opendocument.presentation" => Some(Self::OpenDocument),
            "application/xml" | "text/xml" => Some(Self::Xml),
            "text/html" => Some(Self::Html),
            "text/plain" | "text/csv" | "text/markdown" => Some(Self::Text),
            _ => None,
        }
    }

    /// The name by which the process that reads files knows the kind.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Word => "word",
            Self::Sheet => "sheet",
            Self::Slides => "slides",
            Self::OpenDocument => "open-document",
            Self::Xml => "xml",
            Self::Html => "html",
            Self::Text => "text",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_counts_more_than_the_type() {
        let of = |mime, name| FileKind::of(Some(mime), name);
        assert_eq!(
            of("application/octet-stream", Some("Rechnung.PDF")),
            Some(FileKind::Pdf)
        );
        assert_eq!(of("application/pdf", None), Some(FileKind::Pdf));
        assert_eq!(of("application/pdf", Some("scan")), Some(FileKind::Pdf));
        assert_eq!(
            of(
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                None
            ),
            Some(FileKind::Sheet)
        );
        for (mime, name) in [
            ("image/png", Some("plan.png")),
            ("application/zip", Some("all.zip")),
            ("application/pgp-signature", None),
            ("text/calendar", Some("invite.ics")),
        ] {
            assert_eq!(of(mime, name), None, "{mime}");
        }
    }

    #[test]
    fn every_kind_is_known_by_its_name() {
        for kind in FileKind::ALL {
            assert_eq!(FileKind::from_name(kind.name()), Some(kind));
        }
    }
}
