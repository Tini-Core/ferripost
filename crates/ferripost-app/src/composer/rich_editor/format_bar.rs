//! The formatting bar and the field for the target of a link.

use ferripost_core::i18n::StringKey;
use gpui::{App, Context, FocusHandle, Window, div, prelude::*, px, rgb};

use super::RichEditorView;
use crate::chrome::sidebar::tooltip_for;
use crate::composer::rich_document::FontSizeStep;
use crate::composer::rich_html::safe_href;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

pub(super) struct LinkField {
    pub(super) open: bool,
    pub(super) draft: String,
    error: bool,
    pub(super) focus: FocusHandle,
    pub(super) wants_focus: bool,
}

impl LinkField {
    pub(super) fn new(cx: &mut Context<RichEditorView>) -> Self {
        Self {
            open: false,
            draft: String::new(),
            error: false,
            focus: cx.focus_handle(),
            wants_focus: false,
        }
    }
}

impl RichEditorView {
    pub fn open_link_popover(&mut self, cx: &mut Context<Self>) {
        self.link.open = true;
        self.link.error = false;
        self.link.wants_focus = true;
        self.link.draft = self.core.doc.current_format().link.unwrap_or_default();
        cx.notify();
    }

    pub fn close_link_popover(&mut self, cx: &mut Context<Self>) {
        self.link.open = false;
        self.link.error = false;
        cx.notify();
    }

    pub fn set_link_draft(&mut self, draft: &str, cx: &mut Context<Self>) {
        self.link.draft = draft.to_owned();
        self.link.error = false;
        cx.notify();
    }

    /// Applies the link draft to the selection. Only `https://` and `mailto:`
    /// targets are accepted; anything else (e.g. `javascript:`) shows the
    /// invalid-link warning and changes nothing.
    pub fn apply_link_draft(&mut self, cx: &mut Context<Self>) -> bool {
        if safe_href(&self.link.draft).is_none() {
            self.link.error = true;
            cx.notify();
            return false;
        }
        let draft = self.link.draft.clone();
        self.with_document(|doc| doc.set_link(Some(&draft)), cx);
        self.link.open = false;
        self.link.error = false;
        cx.notify();
        true
    }

    pub fn remove_link(&mut self, cx: &mut Context<Self>) {
        self.with_document(|doc| doc.set_link(None), cx);
        self.link.open = false;
        cx.notify();
    }

    /// Enter applies the link and Escape closes the popover.
    fn handle_link_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" => {
                if self.apply_link_draft(cx) {
                    self.request_focus(cx);
                }
            }
            "escape" => {
                self.close_link_popover(cx);
                self.request_focus(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_format_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let format = self.core.doc.current_format();
        let toggle = |id: &'static str, label: &'static str, name: StringKey, active: bool| {
            format_button(look, id, active)
                .rounded(look.control())
                .min_w(px(38.))
                .tooltip(tooltip_for(
                    self.env.t(name).to_owned(),
                    None,
                    self.env.language,
                ))
                .child(label)
        };
        let editor = cx.entity().downgrade();
        let on_size = move |step: FontSizeStep| {
            let editor = editor.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = editor.update(cx, |this, cx| this.set_size(step, cx));
            }
        };
        let size = |id: &'static str, label: &'static str, name: StringKey, step: FontSizeStep| {
            format_button(look, id, format.size == step)
                .w(px(38.))
                .px(px(8.))
                .tooltip(tooltip_for(
                    self.env.t(name).to_owned(),
                    None,
                    self.env.language,
                ))
                .on_click(on_size(step))
                .child(label)
        };
        div()
            .debug_selector(|| "format-bar".into())
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .mt(px(10.))
            .px(px(12.))
            .py(px(6.))
            .border_y_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.pane))
            .map(|el| {
                if self.link.open {
                    return el.child(self.render_link_field(cx));
                }
                el.child(
                    toggle("format-bold", "B", StringKey::ComposeBold, format.bold)
                        .font_weight(gpui::FontWeight::BOLD)
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                            this.toggle_bold(cx);
                        })),
                )
                .child(
                    toggle(
                        "format-italic",
                        "I",
                        StringKey::ComposeItalic,
                        format.italic,
                    )
                    .italic()
                    .on_click(cx.listener(
                        |this, _: &gpui::ClickEvent, _, cx| {
                            this.toggle_italic(cx);
                        },
                    )),
                )
                .child(
                    toggle(
                        "format-underline",
                        "U",
                        StringKey::ComposeUnderline,
                        format.underline,
                    )
                    .underline()
                    .on_click(cx.listener(
                        |this, _: &gpui::ClickEvent, _, cx| {
                            this.toggle_underline(cx);
                        },
                    )),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        // Without a width the next button covers the last one.
                        .w(px(3. * 38. - 2.))
                        .child(
                            size(
                                "format-size-small",
                                "A-",
                                StringKey::ComposeSizeSmall,
                                FontSizeStep::Small,
                            )
                            .fs_xs()
                            .rounded_l(look.control()),
                        )
                        .child(
                            size(
                                "format-size-normal",
                                "A",
                                StringKey::ComposeSizeNormal,
                                FontSizeStep::Normal,
                            )
                            .fs_md()
                            .ml(px(-1.)),
                        )
                        .child(
                            size(
                                "format-size-large",
                                "A+",
                                StringKey::ComposeSizeLarge,
                                FontSizeStep::Large,
                            )
                            .fs_lg()
                            .ml(px(-1.))
                            .rounded_r(look.control()),
                        ),
                )
                .child(
                    toggle(
                        "format-link",
                        self.env.t(StringKey::ComposeLink),
                        StringKey::ComposeLink,
                        format.link.is_some(),
                    )
                    .on_click(cx.listener(
                        |this, _: &gpui::ClickEvent, _, cx| {
                            this.open_link_popover(cx);
                        },
                    )),
                )
            })
            // An auto margin would swallow the gaps of the row.
            .child(div().flex_1())
            .child(
                format_button(look, "format-close", false)
                    .min_w(px(38.))
                    .rounded(look.control())
                    .tooltip(tooltip_for(
                        self.env.t(StringKey::ComposeHideFormatting).to_owned(),
                        None,
                        self.env.language,
                    ))
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                        if this.link.open {
                            this.close_link_popover(cx);
                        } else {
                            this.toggle_format_bar(cx);
                        }
                    }))
                    .child("×"),
            )
    }

    /// The address of a link, in place of the other format buttons.
    fn render_link_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let editor = cx.entity();
        div()
            .debug_selector(|| "link-popover".into())
            .flex_1()
            .min_w(px(270.))
            .flex()
            .items_center()
            .gap(px(6.))
            .on_key_down(cx.listener(|this, event, _, cx| this.handle_link_key(event, cx)))
            .child(
                div()
                    .debug_selector(|| "link-draft".into())
                    .flex_1()
                    .min_w(px(120.))
                    .child(
                        TextField::new("link-url", &self.link.draft, p)
                            .placeholder("https://…")
                            .focus_handle(&self.link.focus)
                            .boxed()
                            .on_change(move |text, _, cx| {
                                editor.update(cx, |editor, cx| editor.set_link_draft(text, cx));
                            }),
                    ),
            )
            .when(self.link.error, |el| {
                el.child(
                    div()
                        .debug_selector(|| "link-error".into())
                        .fs_sm()
                        .text_color(rgb(p.danger))
                        .child(self.env.t(StringKey::ToastInvalidLink)),
                )
            })
            .child(
                format_button(look, "link-apply", false)
                    .rounded(look.control())
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                        this.apply_link_draft(cx);
                    }))
                    .child(self.env.t(StringKey::ComposeApply)),
            )
            .when(self.core.doc.current_format().link.is_some(), |el| {
                el.child(
                    format_button(look, "link-remove", false)
                        .rounded(look.control())
                        .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                            this.remove_link(cx);
                        }))
                        .child(self.env.t(StringKey::ComposeRemoveLink)),
                )
            })
    }
}

/// A button of the format bar.
fn format_button(look: Look, id: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    let p = look.palette;
    div()
        .debug_selector(move || id.into())
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(11.))
        .cursor_pointer()
        .fs_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .border_1()
        .border_color(rgb(if active { p.accent } else { p.border_strong }))
        .bg(rgb(if active { p.accent_subtle } else { p.content }))
        .hover(|el| el.bg(rgb(p.hover)))
}
