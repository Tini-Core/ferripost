//! Message attachments.
//!
//! One row per attachment with a badge, its name, kind and size, and a button
//! that saves it. A click on the row shows the file. Both go through callbacks
//! that the shell wires to the storage service.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use std::rc::Rc;

use ferripost_core::Language;
use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Div, FontWeight, Stateful, Window, div, px, relative, rgb};

use crate::reader::ReaderEnv;
use crate::ui_kit::Look;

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

impl AttachmentKind {
    fn label(self) -> StringKey {
        match self {
            Self::Pdf => StringKey::MailAttachmentTypePdf,
            Self::Image => StringKey::MailAttachmentTypeImage,
            Self::Document => StringKey::MailAttachmentTypeDocument,
            Self::Spreadsheet => StringKey::MailAttachmentTypeSpreadsheet,
            Self::Presentation => StringKey::MailAttachmentTypePresentation,
            Self::Calendar => StringKey::MailAttachmentTypeCalendar,
            Self::Archive => StringKey::MailAttachmentTypeArchive,
            Self::Audio => StringKey::MailAttachmentTypeAudio,
            Self::Video => StringKey::MailAttachmentTypeVideo,
            Self::Text => StringKey::MailAttachmentTypeText,
            Self::File => StringKey::MailAttachmentTypeFile,
        }
    }
}

/// The badge of a row: the uppercased extension (max 5 chars), else a kind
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
pub(super) fn format_number(value: f64, max_fraction: usize, lang: Language) -> String {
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
    /// The attachment that is fetched for the preview.
    opening: Option<i64>,
    /// Whether the attachment list itself is still loading (skeleton).
    loading: bool,
    on_open: Option<AttachmentHandler>,
    on_save: Option<AttachmentHandler>,
}

/// The least width of a row when two of them share a line.
const COLUMN_WIDTH: f32 = 310.;

impl MessageAttachments {
    pub fn new(env: ReaderEnv, attachments: Vec<AttachmentInfo>, loading: bool) -> Self {
        Self {
            env,
            attachments,
            save_states: std::collections::HashMap::new(),
            opening: None,
            loading,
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

    /// Sets the save state of one attachment (called by the wiring layer as
    /// the save progresses: Saving → Saved / Failed).
    pub fn set_save_state(&mut self, id: i64, state: AttachmentSaveState, cx: &mut Context<Self>) {
        self.save_states.insert(id, state);
        cx.notify();
    }

    pub fn set_opening(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        if self.opening != id {
            self.opening = id;
            cx.notify();
        }
    }

    pub fn save_state(&self, id: i64) -> AttachmentSaveState {
        self.save_states.get(&id).copied().unwrap_or_default()
    }
}

impl MessageAttachments {
    fn row(&self, attachment: &AttachmentInfo, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.env.palette();
        let look = Look::new(self.env.theme, p);
        let id = attachment.id;
        let (mime, name) = (
            attachment.mime_type.as_deref(),
            attachment.filename.as_deref(),
        );
        let title = name.map(str::trim).filter(|name| !name.is_empty());
        let title = title.unwrap_or_else(|| self.env.t(StringKey::MailAttachmentUnknown));
        let state = self.save_state(id);
        let failed = state == AttachmentSaveState::Failed;
        let on_open = self.on_open.clone();
        div()
            .id(("attachment", id as u64))
            .debug_selector(|| "attachment-row".into())
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(58.))
            .py(px(6.))
            .pr(px(6.))
            .rounded(look.control())
            .cursor_pointer()
            .hover(|el| el.bg(rgb(p.hover)))
            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                if let Some(open) = &on_open {
                    open(id, window, cx);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(42.))
                    .h(px(36.))
                    .rounded(look.control())
                    .bg(rgb(p.accent_subtle))
                    .text_color(rgb(p.accent))
                    .fs_xs()
                    .font_weight(FontWeight::BOLD)
                    .line_height(relative(1.))
                    .child(attachment_badge(mime, name)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .fs_md()
                            .line_height(relative(1.25))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.text))
                            .child(one_line(title.to_owned())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .fs_sm()
                            .line_height(relative(1.3))
                            .text_color(rgb(if failed { p.danger } else { p.text2 }))
                            .child(self.env.t(match self.opening {
                                Some(opening) if opening == id => StringKey::MailAttachmentOpening,
                                _ => attachment_kind(mime, name).label(),
                            }))
                            .children(format_attachment_size(attachment.size, self.env.lang)),
                    ),
            )
            .child(self.save_button(id, state, look, cx))
    }

    fn save_button(
        &self,
        id: i64,
        state: AttachmentSaveState,
        look: Look,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = look.palette;
        let (mark, label) = match state {
            AttachmentSaveState::Idle => ("↓", StringKey::MailAttachmentSave),
            AttachmentSaveState::Saving => ("↓", StringKey::MailAttachmentSaving),
            AttachmentSaveState::Saved => ("✓", StringKey::MailAttachmentSaved),
            AttachmentSaveState::Failed => ("↻", StringKey::MailAttachmentRetry),
        };
        // One file at a time, like the save dialog.
        let busy = self
            .save_states
            .values()
            .any(|state| *state == AttachmentSaveState::Saving);
        let on_save = self.on_save.clone();
        div()
            .id(("attachment-save", id as u64))
            .debug_selector(|| "attachment-save".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .min_h(px(32.))
            .px(px(9.))
            .rounded(look.control())
            .fs_sm()
            .line_height(relative(1.2))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(match state {
                AttachmentSaveState::Saved => p.text,
                _ => p.accent,
            }))
            .child(
                div()
                    .w(px(17.))
                    .flex()
                    .justify_center()
                    .fs_lg()
                    .line_height(relative(1.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(mark),
            )
            .child(self.env.t(label))
            // The row below would open the file.
            .on_click(cx.listener(move |_, _: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if let Some(save) = on_save.as_ref().filter(|_| !busy) {
                    save(id, window, cx);
                }
            }))
            .map(|el| match busy {
                true => el.cursor_default().opacity(0.48),
                false => el.hover(|el| el.bg(rgb(p.accent_subtle))),
            })
    }
}

impl Render for MessageAttachments {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        if self.is_empty() {
            return div();
        }
        let count = self.attachments.len();
        let label = if self.loading {
            self.env.t(StringKey::MailAttachmentsLoading).to_owned()
        } else if count == 1 {
            self.env.t(StringKey::MailAttachmentOne).to_owned()
        } else {
            let n = count.to_string();
            self.env
                .fmt(StringKey::MailAttachmentMany, &[("count", &n)])
        };
        let sizes: Vec<_> = self.attachments.iter().map(|a| a.size).collect();
        let total = format_attachment_size(total_attachment_size(&sizes), self.env.lang)
            .filter(|_| !self.loading)
            .map(|size| {
                let total = self
                    .env
                    .fmt(StringKey::MailAttachmentsTotal, &[("size", &size)]);
                div()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(p.text3))
                    .child(total)
            });
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .min_h(px(19.))
            .fs_sm()
            .line_height(relative(1.4))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(p.text2))
            .child(label)
            .children(total);
        let bar = |share: f32| div().w(relative(share)).h(px(7.)).bg(rgb(p.hover));
        div()
            .debug_selector(|| "message-attachments".into())
            .mt(px(18.))
            .pt(px(12.))
            .border_t_1()
            .border_color(rgb(p.border))
            .child(head)
            .map(|el| {
                if self.loading {
                    return el.child(
                        div()
                            .debug_selector(|| "message-attachments-loading".into())
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .mt(px(7.))
                            .p(px(11.))
                            .min_h(px(50.))
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.content))
                            .child(bar(0.55))
                            .child(bar(0.3)),
                    );
                }
                // Two columns once there is room for them. Every row draws the
                // line at its left; the clip hides it in the first column.
                let cell = || div().flex_1().flex_basis(px(COLUMN_WIDTH)).min_w_0();
                let rows = self.attachments.iter().map(|attachment| {
                    cell()
                        .border_l_1()
                        .border_color(rgb(p.border))
                        .child(self.row(attachment, cx))
                });
                // Keeps a last row without a neighbour at the width of a column.
                let filler = (count > 1 && count % 2 == 1).then(cell);
                el.child(
                    div().mt(px(6.)).overflow_hidden().child(
                        div()
                            .ml(px(-1.))
                            .flex()
                            .flex_wrap()
                            .children(rows)
                            .children(filler),
                    ),
                )
            })
    }
}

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

    fn attachment(id: i64, filename: &str, mime_type: &str) -> AttachmentInfo {
        AttachmentInfo {
            id,
            filename: Some(filename.to_owned()),
            mime_type: Some(mime_type.to_owned()),
            size: Some(1536),
        }
    }

    #[gpui::test]
    fn a_row_opens_and_its_button_saves(cx: &mut TestAppContext) {
        let calls: Rc<RefCell<Vec<(&str, i64)>>> = Rc::default();
        let (opened, saved) = (calls.clone(), calls.clone());
        let (view, cx) = cx.add_window_view(|_, _| {
            MessageAttachments::new(
                env(),
                vec![attachment(1, "a.pdf", "application/pdf")],
                false,
            )
            .on_open(move |id, _, _| opened.borrow_mut().push(("open", id)))
            .on_save(move |id, _, _| saved.borrow_mut().push(("save", id)))
        });
        let click = |cx: &mut gpui::VisualTestContext, name, left: bool| {
            let bounds = cx.debug_bounds(name).expect(name);
            let x = if left {
                bounds.left() + px(5.)
            } else {
                bounds.center().x
            };
            cx.simulate_click(
                gpui::point(x, bounds.center().y),
                gpui::Modifiers::default(),
            );
        };
        click(cx, "attachment-row", true);
        click(cx, "attachment-save", false);
        assert_eq!(*calls.borrow(), [("open", 1), ("save", 1)]);

        // A second save waits until the first one is through.
        view.update(cx, |view, cx| {
            view.set_save_state(1, AttachmentSaveState::Saving, cx);
        });
        click(cx, "attachment-save", false);
        assert_eq!(calls.borrow().len(), 2);
        view.update(cx, |view, cx| {
            view.set_save_state(1, AttachmentSaveState::Failed, cx);
        });
        click(cx, "attachment-save", false);
        assert_eq!(calls.borrow().last(), Some(&("save", 1)));
        assert_eq!(calls.borrow().len(), 3);
    }

    #[gpui::test]
    fn attachments_use_two_columns_when_there_is_room(cx: &mut TestAppContext) {
        let files = vec![
            attachment(1, "a.pdf", "application/pdf"),
            attachment(2, "b.png", "image/png"),
            attachment(3, "c.png", "image/png"),
        ];
        let (_, cx) = cx.add_window_view(|_, _| MessageAttachments::new(env(), files, false));
        for (width, columns) in [(700., 2.), (500., 1.)] {
            cx.simulate_resize(gpui::size(px(width), px(600.)));
            cx.run_until_parked();
            let last = cx.debug_bounds("attachment-row").expect("row");
            let expected = width / columns;
            assert!(
                (f32::from(last.size.width) - expected).abs() < 2.,
                "{last:?}"
            );
            assert!(f32::from(last.left()).abs() < 2.);
        }
    }

    #[gpui::test]
    fn attachments_on_their_way_show_a_placeholder(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| MessageAttachments::new(env(), Vec::new(), true));
        assert!(cx.debug_bounds("message-attachments-loading").is_some());
        let (_, cx) = cx.add_window_view(|_, _| MessageAttachments::new(env(), Vec::new(), false));
        assert!(cx.debug_bounds("message-attachments").is_none());
    }
}
