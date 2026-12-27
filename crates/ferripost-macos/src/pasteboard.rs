//! Formatted text from the clipboard. GPUI only hands out its plain text.

/// The formatted text that was copied, as HTML. Must be cleaned before use.
/// `None` when there is none or the platform has no such clipboard.
pub fn copied_html() -> Option<String> {
    #[cfg(target_os = "macos")]
    return macos::html(&objc2_app_kit::NSPasteboard::generalPasteboard());
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::AnyThread as _;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSAttributedStringAppKitDocumentFormats as _, NSAttributedStringDocumentFormats as _,
        NSDocumentTypeDocumentAttribute, NSHTMLTextDocumentType, NSPasteboard,
        NSPasteboardTypeHTML, NSPasteboardTypeRTF,
    };
    use objc2_foundation::{NSAttributedString, NSData, NSDictionary, NSRange};

    /// More than any signature has.
    const MAX_BYTES: usize = 10 * 1024 * 1024;

    pub(super) fn html(pasteboard: &NSPasteboard) -> Option<String> {
        // SAFETY: constants of AppKit, set before the app starts.
        #[allow(unsafe_code)]
        let (html, rtf) = unsafe { (NSPasteboardTypeHTML, NSPasteboardTypeRTF) };
        let data = |kind| {
            pasteboard
                .dataForType(kind)
                .filter(|data| data.length() <= MAX_BYTES)
        };
        let bytes = match data(html) {
            Some(html) => html,
            None => rtf_to_html(&*data(rtf)?)?,
        };
        String::from_utf8(bytes.to_vec()).ok()
    }

    /// Programs such as TextEdit and Pages only offer RTF.
    fn rtf_to_html(rtf: &NSData) -> Option<Retained<NSData>> {
        // SAFETY: no attributes are asked for, so the pointer may be null.
        #[allow(unsafe_code)]
        let text = unsafe {
            NSAttributedString::initWithRTF_documentAttributes(
                NSAttributedString::alloc(),
                rtf,
                None,
            )
        }?;
        let all = NSRange::new(0, text.length());
        // SAFETY: the document type takes this constant, as AppKit asks for.
        #[allow(unsafe_code)]
        unsafe {
            let kind = NSDictionary::from_slices(
                &[NSDocumentTypeDocumentAttribute],
                &[NSHTMLTextDocumentType.as_ref()],
            );
            text.dataFromRange_documentAttributes_error(all, &kind).ok()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use objc2_foundation::NSString;

        #[test]
        #[allow(unsafe_code)]
        fn formatted_text_comes_as_html() {
            // A clipboard of its own, so that the real one stays untouched.
            let pasteboard = NSPasteboard::pasteboardWithUniqueName();
            assert_eq!(html(&pasteboard), None);

            let rtf = NSData::with_bytes(br"{\rtf1\ansi {\b Ada} Lovelace}");
            pasteboard.clearContents();
            // SAFETY: a constant of AppKit.
            assert!(pasteboard.setData_forType(Some(&rtf), unsafe { NSPasteboardTypeRTF }));
            let from_rtf = html(&pasteboard).expect("HTML from RTF");
            assert!(from_rtf.contains("Ada") && from_rtf.contains("Lovelace"));
            assert!(from_rtf.contains('<'), "{from_rtf}");

            let source = NSString::from_str("<b>Zoë</b>");
            // SAFETY: a constant of AppKit.
            assert!(pasteboard.setString_forType(&source, unsafe { NSPasteboardTypeHTML }));
            assert_eq!(html(&pasteboard).as_deref(), Some("<b>Zoë</b>"));
        }
    }
}
