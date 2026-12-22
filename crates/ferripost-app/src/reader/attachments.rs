//! Message attachments.
//!
//! Attachment chips with filename, human-readable size, a kind badge and
//! Save/Open action callbacks. Clicking a chip opens the attachment, the
//! Save button stores it — both go through callbacks the composition root
//! wires to the storage service.

use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::Language;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, ElementId, FontWeight, SharedString, Window, div, px, rgb};

use crate::reader::ReaderEnv;

/// An attachment action callback (open or save), passing the attachment id.
type AttachmentHandler = Rc<dyn Fn(i64, &mut Window, &mut App)>;

/// The save state of one attachment (per-attachment, set by the wiring layer
/// as the save progresses).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AttachmentSaveState {
    /// Not saved yet — the Save action is offered.
    #[default]
    Idle,
    /// A save is in flight.
    Saving,
    /// Saved to disk.
    Saved,
    /// The save failed; a retry is offered.
    Failed,
}

/// One attachment of a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentInfo {
    pub id: i64,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<i64>,
}

/// The attachment kind, from MIME type first, then filename extension
/// (port of `attachmentKind`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttachmentKind {
    Pdf,
    Image,
    Document,
    Spreadsheet,
    Presentation,
    Calendar,
    Archive,
    Audio,
    Video,
    Text,
    File,
}

/// The filename extension (1–12 alphanumeric characters at the end), like
/// the renderer's `/\.([a-z0-9]{1,12})$/i`.
fn extension_of(filename: Option<&str>) -> Option<String> {
    let filename = filename?.trim();
    let dot = filename.rfind('.')?;
    let ext = &filename[dot + 1..];
    if ext.is_empty() || ext.len() > 12 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(ext.to_lowercase())
}

pub fn attachment_kind(mime_type: Option<&str>, filename: Option<&str>) -> AttachmentKind {
    use AttachmentKind::*;
    let mime = mime_type.unwrap_or("").to_lowercase();
    let ext = extension_of(filename);
    let ext_is = |list: &[&str]| ext.as_deref().is_some_and(|e| list.contains(&e));
    if mime.contains("pdf") || ext_is(&["pdf"]) {
        return Pdf;
    }
    if mime.starts_with("image/") || ext_is(&["png", "jpg", "jpeg", "gif", "webp", "heic", "svg"]) {
        return Image;
    }
    if mime.contains("spreadsheet")
        || mime.contains("excel")
        || ext_is(&["xls", "xlsx", "ods", "csv"])
    {
        return Spreadsheet;
    }
    if mime.contains("presentation")
        || mime.contains("powerpoint")
        || ext_is(&["ppt", "pptx", "odp"])
    {
        return Presentation;
    }
    if mime.contains("wordprocessing")
        || mime.contains("msword")
        || mime.contains("opendocument.text")
        || ext_is(&["doc", "docx", "odt", "rtf"])
    {
        return Document;
    }
    if mime.contains("calendar") || ext_is(&["ics"]) {
        return Calendar;
    }
    if mime.contains("zip")
        || mime.contains("compressed")
        || ext_is(&["zip", "rar", "7z", "gz", "tar"])
    {
        return Archive;
    }
    if mime.starts_with("audio/") {
        return Audio;
    }
    if mime.starts_with("video/") {
        return Video;
    }
    if mime.starts_with("text/") {
        return Text;
    }
    File
}

/// The chip badge: the uppercased extension (max 5 chars), else a kind
/// fallback (port of `attachmentBadge`).
pub fn attachment_badge(mime_type: Option<&str>, filename: Option<&str>) -> String {
    if let Some(ext) = extension_of(filename) {
        return ext.chars().take(5).collect::<String>().to_uppercase();
    }
    match attachment_kind(mime_type, filename) {
        AttachmentKind::Pdf => "PDF",
        AttachmentKind::Image => "IMG",
        AttachmentKind::Document => "DOC",
        AttachmentKind::Spreadsheet => "XLS",
        AttachmentKind::Presentation => "PPT",
        AttachmentKind::Calendar => "ICS",
        AttachmentKind::Archive => "ZIP",
        AttachmentKind::Audio => "AUD",
        AttachmentKind::Video => "VID",
        AttachmentKind::Text => "TXT",
        AttachmentKind::File => "FILE",
    }
    .to_owned()
}

/// Groups the integer part in thousands with the locale's separator.
fn group_thousands(int: &str, lang: Language) -> String {
    let separator = match lang {
        Language::De => '.',
        Language::En => ',',
    };
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            grouped.push(separator);
        }
        grouped.push(c);
    }
    grouped
}

/// Formats a number like `Intl.NumberFormat` with `maximumFractionDigits`:
/// rounded half away from zero, trailing zeros trimmed, locale separators.
fn format_number(value: f64, max_fraction: usize, lang: Language) -> String {
    let factor = 10_f64.powi(max_fraction as i32);
    let rounded = (value * factor).round() / factor;
    let formatted = format!("{rounded:.max_fraction$}");
    let (int, frac) = formatted
        .split_once('.')
        .map_or((formatted.as_str(), ""), |(i, f)| (i, f));
    let frac = frac.trim_end_matches('0');
    let grouped = group_thousands(int, lang);
    if frac.is_empty() {
        grouped
    } else {
        let decimal = match lang {
            Language::De => ',',
            Language::En => '.',
        };
        format!("{grouped}{decimal}{frac}")
    }
}

/// Human-readable size ("1.5 MB", "1.023 KB" in German), port of
/// `formatAttachmentSize`. Negative or missing sizes yield `None`.
pub fn format_attachment_size(size: Option<i64>, lang: Language) -> Option<String> {
    let size = size?;
    if size < 0 {
        return None;
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let max_fraction = if unit > 0 && value < 10.0 { 1 } else { 0 };
    Some(format!(
        "{} {}",
        format_number(value, max_fraction, lang),
        UNITS[unit]
    ))
}

/// The sum of the known sizes, when at least one is known.
pub fn total_attachment_size(sizes: &[Option<i64>]) -> Option<i64> {
    let known: Vec<i64> = sizes
        .iter()
        .flatten()
        .copied()
        .filter(|s| *s >= 0)
        .collect();
    if known.is_empty() {
        return None;
    }
    Some(known.iter().sum())
}

/// The attachment chips below a message body.
pub struct MessageAttachments {
    env: ReaderEnv,
    attachments: Vec<AttachmentInfo>,
    /// Per-attachment save state, keyed by attachment id.
    save_states: std::collections::HashMap<i64, AttachmentSaveState>,
    /// Whether the attachment list itself is still loading (skeleton).
    loading: bool,
    on_open: Option<AttachmentHandler>,
    on_save: Option<AttachmentHandler>,
}

impl MessageAttachments {
    pub fn new(env: ReaderEnv, attachments: Vec<AttachmentInfo>, _cx: &mut Context<Self>) -> Self {
        Self {
            env,
            attachments,
            save_states: std::collections::HashMap::new(),
            loading: false,
            on_open: None,
            on_save: None,
        }
    }

    pub fn on_open(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Rc::new(f));
        self
    }

    pub fn on_save(mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) -> Self {
        self.on_save = Some(Rc::new(f));
        self
    }

    /// Sets the open handler after construction (for parent event wiring).
    pub fn set_on_open(&mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) {
        self.on_open = Some(Rc::new(f));
    }

    /// Sets the save handler after construction (for parent event wiring).
    pub fn set_on_save(&mut self, f: impl Fn(i64, &mut Window, &mut App) + 'static) {
        self.on_save = Some(Rc::new(f));
    }

    pub fn is_empty(&self) -> bool {
        self.attachments.is_empty() && !self.loading
    }

    /// Sets the loading skeleton state (attachments are being fetched).
    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        cx.notify();
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Sets the save state of one attachment (called by the wiring layer as
    /// the save progresses: Saving → Saved / Failed).
    pub fn set_save_state(&mut self, id: i64, state: AttachmentSaveState, cx: &mut Context<Self>) {
        self.save_states.insert(id, state);
        cx.notify();
    }

    pub fn save_state(&self, id: i64) -> AttachmentSaveState {
        self.save_states.get(&id).copied().unwrap_or_default()
    }
}

impl Render for MessageAttachments {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        if self.loading {
            return div()
                .debug_selector(|| "message-attachments".into())
                .flex()
                .flex_col()
                .gap_2()
                .mt_2()
                .child(
                    div()
                        .debug_selector(|| "message-attachments-loading".into())
                        .fs_md()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::MailAttachmentsLoading)),
                )
                .child(
                    div()
                        .debug_selector(|| "message-attachments-skeleton".into())
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children((0..3usize).map(|index| {
                            div()
                                .id(("attachment-skeleton", index))
                                .h(px(28.))
                                .w(px(140.))
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .bg(rgb(p.hover))
                        })),
                );
        }
        if self.attachments.is_empty() {
            return div();
        }
        let count = self.attachments.len();
        let count_label = if count == 1 {
            self.env.t(StringKey::MailAttachmentOne).to_owned()
        } else {
            let n = count.to_string();
            self.env
                .fmt(StringKey::MailAttachmentMany, &[("count", &n)])
        };
        let total =
            total_attachment_size(&self.attachments.iter().map(|a| a.size).collect::<Vec<_>>())
                .and_then(|size| format_attachment_size(Some(size), self.env.lang))
                .map(|size| {
                    self.env
                        .fmt(StringKey::MailAttachmentsTotal, &[("size", &size)])
                });
        let chips: Vec<StatefulChip> = self
            .attachments
            .iter()
            .map(|attachment| {
                let id = attachment.id;
                let badge = attachment_badge(
                    attachment.mime_type.as_deref(),
                    attachment.filename.as_deref(),
                );
                let filename = attachment
                    .filename
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.env.t(StringKey::MailAttachmentUnknown).to_owned());
                let size = format_attachment_size(attachment.size, self.env.lang);
                let on_open = self.on_open.clone();
                let on_save = self.on_save.clone();
                let save_state = self.save_state(id);
                let save_label: SharedString = match save_state {
                    AttachmentSaveState::Idle => self.env.t(StringKey::MailAttachmentSave).into(),
                    AttachmentSaveState::Saving => {
                        self.env.t(StringKey::MailAttachmentSaving).into()
                    }
                    AttachmentSaveState::Saved => self.env.t(StringKey::MailAttachmentSaved).into(),
                    AttachmentSaveState::Failed => {
                        self.env.t(StringKey::MailAttachmentRetry).into()
                    }
                };
                div()
                    .id(ElementId::NamedInteger(
                        SharedString::from("attachment-chip"),
                        id as u64,
                    ))
                    .debug_selector(|| "attachment-chip".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                        if let Some(callback) = &on_open {
                            callback(id, window, cx);
                        }
                    }))
                    .child(
                        div()
                            .flex_none()
                            .px_1()
                            .rounded_md()
                            .bg(rgb(p.accent_subtle))
                            .fs_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.accent))
                            .child(badge),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .one_line()
                            .fs_md()
                            .text_color(rgb(p.text))
                            .child(filename),
                    )
                    .when_some(size, |el, size| {
                        el.child(
                            div()
                                .flex_none()
                                .fs_xs()
                                .text_color(rgb(p.text3))
                                .child(size),
                        )
                    })
                    .child(
                        div()
                            .id(ElementId::NamedInteger(
                                SharedString::from("attachment-save"),
                                id as u64,
                            ))
                            .debug_selector(|| "attachment-save".into())
                            .flex_none()
                            .fs_xs()
                            .when(
                                save_state != AttachmentSaveState::Saving
                                    && save_state != AttachmentSaveState::Saved,
                                |el| {
                                    el.cursor_pointer()
                                        .text_color(rgb(
                                            if save_state == AttachmentSaveState::Failed {
                                                p.danger
                                            } else {
                                                p.accent
                                            },
                                        ))
                                        .underline()
                                        .on_click(cx.listener(
                                            move |_, _: &gpui::ClickEvent, window, cx| {
                                                if let Some(callback) = &on_save {
                                                    callback(id, window, cx);
                                                }
                                            },
                                        ))
                                },
                            )
                            .when(save_state == AttachmentSaveState::Saving, |el| {
                                el.text_color(rgb(p.text3))
                            })
                            .when(save_state == AttachmentSaveState::Saved, |el| {
                                el.text_color(rgb(p.success))
                            })
                            .child(save_label),
                    )
            })
            .collect();
        div()
            .debug_selector(|| "message-attachments".into())
            .flex()
            .flex_col()
            .gap_2()
            .mt_2()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .fs_md()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.text2))
                            .child(count_label),
                    )
                    .when_some(total, |el, total| {
                        el.child(div().fs_xs().text_color(rgb(p.text3)).child(total))
                    }),
            )
            .child(div().flex().flex_wrap().gap_2().children(chips))
    }
}

/// The concrete chip element type (stateful div), named for the collect above.
type StatefulChip = gpui::Stateful<gpui::Div>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use gpui::TestAppContext;
    use std::cell::RefCell;

    fn env() -> ReaderEnv {
        ReaderEnv::new(Theme::Ferripost, Mode::Light, Language::En)
    }

    #[test]
    fn kind_detection_prefers_mime_then_extension() {
        assert_eq!(
            attachment_kind(Some("application/pdf"), None),
            AttachmentKind::Pdf
        );
        assert_eq!(
            attachment_kind(None, Some("photo.PNG")),
            AttachmentKind::Image
        );
        assert_eq!(
            attachment_kind(Some("application/vnd.ms-excel"), None),
            AttachmentKind::Spreadsheet
        );
        assert_eq!(
            attachment_kind(None, Some("slides.pptx")),
            AttachmentKind::Presentation
        );
        assert_eq!(
            attachment_kind(None, Some("letter.docx")),
            AttachmentKind::Document
        );
        assert_eq!(
            attachment_kind(None, Some("invite.ics")),
            AttachmentKind::Calendar
        );
        assert_eq!(
            attachment_kind(None, Some("bundle.tar.gz")),
            AttachmentKind::Archive
        );
        assert_eq!(
            attachment_kind(Some("audio/mpeg"), None),
            AttachmentKind::Audio
        );
        assert_eq!(
            attachment_kind(Some("video/mp4"), None),
            AttachmentKind::Video
        );
        assert_eq!(
            attachment_kind(Some("text/plain"), None),
            AttachmentKind::Text
        );
        assert_eq!(
            attachment_kind(None, Some("data.bin")),
            AttachmentKind::File
        );
        assert_eq!(attachment_kind(None, None), AttachmentKind::File);
    }

    #[test]
    fn badge_uses_extension_or_kind_fallback() {
        assert_eq!(attachment_badge(None, Some("report.pdf")), "PDF");
        assert_eq!(attachment_badge(None, Some("long-extension.jpeg")), "JPEG");
        assert_eq!(attachment_badge(Some("image/png"), None), "IMG");
        assert_eq!(attachment_badge(None, None), "FILE");
        assert_eq!(attachment_badge(None, Some("no-extension")), "FILE");
    }

    #[test]
    fn size_formatting_matches_the_renderer() {
        let en = |size: Option<i64>| format_attachment_size(size, Language::En);
        assert_eq!(en(None), None);
        assert_eq!(en(Some(-1)), None);
        assert_eq!(en(Some(0)).as_deref(), Some("0 B"));
        assert_eq!(en(Some(512)).as_deref(), Some("512 B"));
        assert_eq!(en(Some(1023)).as_deref(), Some("1,023 B"));
        assert_eq!(en(Some(1024)).as_deref(), Some("1 KB"));
        assert_eq!(en(Some(1536)).as_deref(), Some("1.5 KB"));
        assert_eq!(en(Some(10 * 1024)).as_deref(), Some("10 KB"));
        assert_eq!(en(Some(1024 * 1024)).as_deref(), Some("1 MB"));
        assert_eq!(
            en(Some(5 * 1024 * 1024 + 512 * 1024)).as_deref(),
            Some("5.5 MB")
        );
        // German separators.
        let de = |size: Option<i64>| format_attachment_size(size, Language::De);
        assert_eq!(de(Some(1023)).as_deref(), Some("1.023 B"));
        assert_eq!(de(Some(1536)).as_deref(), Some("1,5 KB"));
    }

    #[test]
    fn total_size_sums_known_sizes() {
        assert_eq!(total_attachment_size(&[]), None);
        assert_eq!(total_attachment_size(&[None, None]), None);
        assert_eq!(
            total_attachment_size(&[Some(100), None, Some(28)]),
            Some(128)
        );
    }

    #[gpui::test]
    fn attachments_render_chips_with_actions(cx: &mut TestAppContext) {
        let opened: Rc<RefCell<Vec<i64>>> = Rc::new(RefCell::new(Vec::new()));
        let saved: Rc<RefCell<Vec<i64>>> = Rc::new(RefCell::new(Vec::new()));
        let opened_clone = opened.clone();
        let saved_clone = saved.clone();
        let attachments = vec![
            AttachmentInfo {
                id: 1,
                filename: Some("report.pdf".to_owned()),
                mime_type: Some("application/pdf".to_owned()),
                size: Some(1536),
            },
            AttachmentInfo {
                id: 2,
                filename: None,
                mime_type: Some("image/png".to_owned()),
                size: None,
            },
        ];
        let (view, cx) = cx.add_window_view(|_, cx| {
            MessageAttachments::new(env(), attachments, cx)
                .on_open(move |id, _, _| opened_clone.borrow_mut().push(id))
                .on_save(move |id, _, _| saved_clone.borrow_mut().push(id))
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-attachments").is_some());
        assert!(cx.debug_bounds("attachment-chip").is_some());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));

        // Empty list renders nothing.
        let (view, cx) = cx.add_window_view(|_, cx| MessageAttachments::new(env(), Vec::new(), cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.is_empty()));
    }

    #[gpui::test]
    fn attachments_render_across_themes_and_modes(cx: &mut TestAppContext) {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let env = ReaderEnv::new(theme, mode, Language::De);
                let attachments = vec![AttachmentInfo {
                    id: 7,
                    filename: Some("foto.jpg".to_owned()),
                    mime_type: Some("image/jpeg".to_owned()),
                    size: Some(2048),
                }];
                let (view, cx) =
                    cx.add_window_view(|_, cx| MessageAttachments::new(env, attachments, cx));
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("message-attachments").is_some(),
                    "{theme:?} {mode:?}"
                );
                view.read_with(cx, |view, _| assert!(!view.is_empty()));
            }
        }
    }

    #[gpui::test]
    fn attachments_loading_skeleton_and_save_states(cx: &mut TestAppContext) {
        let env = env();

        // Loading: skeleton shows, no chips.
        let (view, cx) =
            cx.add_window_view(|_, cx| MessageAttachments::new(env.clone(), Vec::new(), cx));
        view.update(cx, |view, cx| view.set_loading(true, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("message-attachments-loading").is_some());
        assert!(cx.debug_bounds("message-attachments-skeleton").is_some());
        assert!(cx.debug_bounds("attachment-chip").is_none());
        view.read_with(cx, |view, _| assert!(!view.is_empty()));

        // Save state progression on a real attachment.
        let attachments = vec![AttachmentInfo {
            id: 42,
            filename: Some("report.pdf".to_owned()),
            mime_type: Some("application/pdf".to_owned()),
            size: Some(1024),
        }];
        let (view, cx) = cx.add_window_view(|_, cx| MessageAttachments::new(env, attachments, cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.save_state(42), AttachmentSaveState::Idle);
        });
        view.update(cx, |view, cx| {
            view.set_save_state(42, AttachmentSaveState::Saving, cx);
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.save_state(42), AttachmentSaveState::Saving);
        });
        view.update(cx, |view, cx| {
            view.set_save_state(42, AttachmentSaveState::Saved, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.save_state(42), AttachmentSaveState::Saved);
        });
        view.update(cx, |view, cx| {
            view.set_save_state(42, AttachmentSaveState::Failed, cx);
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.save_state(42), AttachmentSaveState::Failed);
        });
    }
}
