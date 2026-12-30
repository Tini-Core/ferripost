//! The rows that the new-message sheet, the reply card and the follow-up
//! editor share: actions, attachments, signature, messages.

use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke};
use crate::one_line::one_line;
use crate::type_scale::{LETTER_FONT, TypeScale as _};
use crate::ui_kit::{Button, ButtonKind};
use gpui::{
    App, ClipboardEntry, Div, ExternalPaths, FontWeight, InteractiveElement, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rgb,
};
use std::rc::Rc;

use super::{ComposerEnv, OfferedFiles, OutgoingAttachment, SignatureView};
use ferripost_core::Language;
use ferripost_core::i18n::StringKey;

/// Below this width the key hints leave the action row.
const HIDE_KEYS_BELOW: f32 = 440.;
/// Below this width "Dictate" is only an icon.
const HIDE_DICTATE_LABEL_BELOW: f32 = 360.;

/// A press in the action row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposerAction {
    Send,
    /// Choose when the mail goes out.
    SendLater,
    Dictate,
    /// Choose a text template.
    Template,
    Attach,
    Format,
    /// Discard the text, or close an empty editor.
    Leave,
}

/// Everything the action row shows.
pub struct ActionRow {
    pub env: ComposerEnv,
    /// Prefix of the element ids, such as `reply`.
    pub prefix: &'static str,
    pub send_label: SharedString,
    pub can_send: bool,
    pub listening: bool,
    pub busy: bool,
    /// Offers to choose when the mail goes out.
    pub later: bool,
    /// Offers text templates.
    pub template: bool,
    /// Offers to attach files.
    pub attach: bool,
    pub format_open: bool,
    /// A hint next to the tools, such as "No subject".
    pub note: Option<&'static str>,
    /// The label of the quiet button at the end.
    pub leave: Option<&'static str>,
    /// Width of the frame, once known.
    pub width: f32,
}

impl ActionRow {
    pub fn render(self, act: impl Fn(ComposerAction, &mut Window, &mut App) + 'static) -> Div {
        let (env, prefix) = (self.env, self.prefix);
        let look = env.look();
        let p = look.palette;
        let act = Rc::new(act);
        let press = |action: ComposerAction| {
            let act = act.clone();
            move |window: &mut Window, cx: &mut App| act(action, window, cx)
        };
        let id = move |name: &str| format!("{prefix}-{name}");
        let idle = !self.busy && !self.listening;
        let keys = self.width >= HIDE_KEYS_BELOW;
        let dictate_label = if self.width < HIDE_DICTATE_LABEL_BELOW {
            ""
        } else if self.listening {
            env.t(StringKey::ComposerStopRecording)
        } else {
            env.t(StringKey::ComposerDictate)
        };
        let tool = |name: &str, active: bool, enabled: bool, action| {
            let press = press(action);
            let selector = id(name);
            div()
                .id(SharedString::from(id(name)))
                .debug_selector(move || selector)
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(34.))
                .rounded(look.control())
                .when(active, |el| {
                    el.border_1()
                        .border_color(rgb(p.accent))
                        .bg(rgb(p.accent_subtle))
                })
                .when(!enabled, |el| el.opacity(0.42))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(|el| el.bg(rgb(p.hover)))
                        .on_click(move |_, window, cx| press(window, cx))
                })
        };
        let tip = |label, keys| tooltip_for(env.t(label).to_owned(), keys, env.language);
        let format_color = if self.format_open { p.accent } else { p.text2 };
        div()
            .debug_selector(move || id("footer"))
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .pt(px(10.))
            .pb(px(12.))
            .child(
                Button::new(
                    look,
                    ButtonKind::Primary,
                    id("send"),
                    self.send_label.clone(),
                )
                .icon(IconKind::Send)
                .when_keys(keys, "⌘↵")
                .enabled(self.can_send && idle)
                .on_click(press(ComposerAction::Send)),
            )
            .when(self.later, |el| {
                el.child(
                    tool(
                        "send-later",
                        false,
                        self.can_send && idle,
                        ComposerAction::SendLater,
                    )
                    .tooltip(tip(StringKey::SendLater, Some("⌘⇧↵")))
                    .child(icon_with_stroke(
                        IconKind::Clock,
                        18.,
                        1.75,
                        rgb(p.text2),
                    )),
                )
            })
            .child(
                Button::new(look, ButtonKind::Outline, id("dictate"), dictate_label)
                    .icon(if self.listening {
                        IconKind::X
                    } else {
                        IconKind::Mic
                    })
                    .accent_icon()
                    .when_keys(keys, "⌘D")
                    .enabled(!self.busy)
                    .on_click(press(ComposerAction::Dictate)),
            )
            // An empty stretch instead of an auto margin: with wrapping, an
            // auto margin swallows the gaps of its row.
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .when(self.template, |el| {
                        el.child(
                            tool("template", false, idle, ComposerAction::Template)
                                .tooltip(tip(StringKey::ComposeTemplate, Some("⌘⇧T")))
                                .child(icon_with_stroke(
                                    IconKind::Template,
                                    18.,
                                    1.75,
                                    rgb(p.text2),
                                )),
                        )
                    })
                    .when(self.attach, |el| {
                        el.child(
                            tool("attach", false, idle, ComposerAction::Attach)
                                .tooltip(tip(StringKey::ComposeAttach, None))
                                .child(icon_with_stroke(IconKind::Clip, 18., 1.75, rgb(p.text2))),
                        )
                    })
                    .child(
                        tool(
                            "format-toggle",
                            self.format_open,
                            idle,
                            ComposerAction::Format,
                        )
                        .tooltip(tip(StringKey::ComposerFormat, Some("⌘⇧F")))
                        .child(
                            div()
                                .font_family(LETTER_FONT)
                                .font_weight(FontWeight::SEMIBOLD)
                                .fs_base()
                                .text_color(rgb(format_color))
                                .child("Aa"),
                        ),
                    ),
            )
            .when_some(self.note, |el, note| {
                el.child(
                    div()
                        .debug_selector(move || id("send-note"))
                        .flex_none()
                        .fs_sm()
                        .text_color(rgb(p.text2))
                        .child(note),
                )
            })
            .when_some(self.leave, |el, label| {
                el.child(
                    Button::new(look, ButtonKind::Quiet, id("discard"), label)
                        .enabled(idle)
                        .on_click(press(ComposerAction::Leave)),
                )
            })
    }
}

impl Button {
    fn when_keys(self, shown: bool, keys: &'static str) -> Self {
        if shown { self.kbd(keys) } else { self }
    }
}

/// The short type label of a file, such as `PDF`.
pub fn attachment_badge(mime: &str, filename: &str) -> String {
    if mime.starts_with("image/") {
        return "IMG".to_owned();
    }
    let extension = filename.rsplit_once('.').map(|(_, ext)| ext);
    match extension {
        Some(ext) if (1..=4).contains(&ext.chars().count()) => ext.to_uppercase(),
        _ => "FILE".to_owned(),
    }
}

/// A file size for people, such as `1.4 MB` or `1,4 MB`.
pub fn attachment_size(bytes: u64, language: Language) -> String {
    let decimal = |value: f64, unit: &str| {
        let text = if value >= 10. {
            format!("{value:.0}")
        } else {
            format!("{value:.1}")
        };
        match language {
            Language::De => format!("{} {unit}", text.replace('.', ",")),
            Language::En => format!("{text} {unit}"),
        }
    };
    match bytes as f64 {
        size if size < 1024. => format!("{bytes} B"),
        size if size < 1024. * 1024. => decimal(size / 1024., "KB"),
        size => decimal(size / (1024. * 1024.), "MB"),
    }
}

/// The group whose drop area shows while files hover over it.
const DROP_GROUP: &str = "composer-files";

/// Takes files that are dropped on the composer and pictures pasted into it.
pub fn takes_files<E: InteractiveElement>(
    composer: E,
    take: impl Fn(OfferedFiles, &mut Window, &mut App) + 'static,
) -> E {
    let take = Rc::new(take);
    let paste = Rc::clone(&take);
    composer
        .group(DROP_GROUP)
        .on_drop(move |files: &ExternalPaths, window, cx| {
            take(OfferedFiles::Paths(files.paths().to_vec()), window, cx);
        })
        .capture_key_down(move |event, window, cx| {
            let keys = &event.keystroke;
            if !(keys.modifiers.platform && keys.key == "v") {
                return;
            }
            let picture = cx.read_from_clipboard().and_then(|item| {
                item.into_entries().find_map(|entry| match entry {
                    ClipboardEntry::Image(image) => Some(image),
                    ClipboardEntry::String(_) | ClipboardEntry::ExternalPaths(_) => None,
                })
            });
            if let Some(image) = picture {
                cx.stop_propagation();
                let mime_type = image.format.mime_type().to_owned();
                let bytes = image.bytes;
                paste(OfferedFiles::Picture { mime_type, bytes }, window, cx);
            }
        })
}

/// Shows where files go while they hover over the composer.
pub fn drop_area(env: ComposerEnv) -> Div {
    let p = env.palette();
    div()
        .debug_selector(|| "composer-drop-area".into())
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .invisible()
        .group_drag_over::<ExternalPaths>(DROP_GROUP, |el| el.visible())
        .p(px(14.))
        .border_2()
        .border_dashed()
        .border_color(rgb(p.accent))
        .bg(rgb(p.content))
        .text_center()
        .fs_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.accent))
        .child(env.t(StringKey::ComposeDropFiles))
}

/// The attached files, each with a remove button.
pub fn attachment_list(
    env: ComposerEnv,
    attachments: &[OutgoingAttachment],
    remove: impl Fn(&str, &mut Window, &mut App) + 'static,
) -> Div {
    let look = env.look();
    let p = look.palette;
    let remove = Rc::new(remove);
    div()
        .debug_selector(|| "compose-attachments".into())
        .flex_none()
        .flex()
        .flex_wrap()
        .gap(px(6.))
        .pt(px(10.))
        .children(attachments.iter().enumerate().map(|(index, attachment)| {
            let (key, remove) = (attachment.key.clone(), remove.clone());
            div()
                .debug_selector(|| "compose-attachment".into())
                .flex()
                .items_center()
                .gap(px(7.))
                .max_w(px(300.))
                .py(px(4.))
                .pl(px(6.))
                .pr(px(4.))
                .border_1()
                .border_color(rgb(p.border))
                .rounded(look.control())
                .bg(rgb(p.pane))
                .fs_sm()
                .child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .rounded(look.small())
                        .bg(rgb(p.accent_subtle))
                        .text_color(rgb(p.accent))
                        .font_weight(FontWeight::SEMIBOLD)
                        .fs_xs()
                        .child(attachment_badge(
                            &attachment.mime_type,
                            &attachment.filename,
                        )),
                )
                .child(div().min_w_0().child(one_line(attachment.filename.clone())))
                .child(
                    div()
                        .flex_none()
                        .fs_xs()
                        .text_color(rgb(p.text2))
                        .child(attachment_size(attachment.size_bytes, env.language)),
                )
                .child(
                    div()
                        .id(("attachment-remove", index))
                        .debug_selector(|| "attachment-remove".into())
                        .flex_none()
                        .px(px(5.))
                        .cursor_pointer()
                        .text_color(rgb(p.text2))
                        .hover(|el| el.text_color(rgb(p.danger)))
                        .on_click(move |_, window, cx| remove(&key, window, cx))
                        .child("×"),
                )
        }))
}

/// The signature under the text, as it goes out.
pub fn signature_block(env: ComposerEnv, signature: &SignatureView) -> Div {
    let p = env.palette();
    div()
        .flex_none()
        .border_t_1()
        .border_dashed()
        .border_color(rgb(p.border))
        .pt(px(10.))
        .pb(px(12.))
        .fs_sm()
        .text_color(rgb(p.text2))
        .child(signature.in_composer(env))
}

/// A status, result or error row: at least 40 px high under a hairline.
pub fn notice_row(env: ComposerEnv, danger: bool) -> Div {
    let p = env.palette();
    div()
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.))
        .gap_y(px(4.))
        .min_h(px(40.))
        .px(px(12.))
        .py(px(6.))
        .fs_sm()
        .border_color(rgb(p.border))
        .text_color(rgb(if danger { p.danger } else { p.text2 }))
        .map(|el| {
            if danger {
                el.border_l(px(3.))
                    .border_color(rgb(p.danger))
                    .bg(rgb(p.danger_subtle))
            } else {
                el.border_t_1()
            }
        })
}

/// An underlined action inside a notice row.
pub fn notice_action(
    env: ComposerEnv,
    id: &'static str,
    label: &'static str,
    click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let p = env.palette();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .px(px(4.))
        .py(px(2.))
        .rounded(env.look().small())
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.accent))
        .underline()
        .hover(|el| el.bg(rgb(p.hover)))
        .on_click(move |_, window, cx| click(window, cx))
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_show_a_type_and_a_readable_size() {
        assert_eq!(attachment_badge("image/png", "a.png"), "IMG");
        assert_eq!(attachment_badge("application/pdf", "a.b.pdf"), "PDF");
        assert_eq!(attachment_badge("x/y", "README"), "FILE");
        assert_eq!(attachment_badge("x/y", "a.longext"), "FILE");
        assert_eq!(attachment_size(900, Language::De), "900 B");
        assert_eq!(attachment_size(1536, Language::De), "1,5 KB");
        assert_eq!(attachment_size(1536, Language::En), "1.5 KB");
        assert_eq!(attachment_size(12 * 1024 * 1024, Language::En), "12 MB");
    }
}
