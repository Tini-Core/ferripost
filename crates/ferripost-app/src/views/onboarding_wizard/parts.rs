//! What the steps of the onboarding have in common: headings, notes, buttons
//! and fields.

use ferripost_core::i18n::StringKey;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px, relative, rgb};
use zeroize::Zeroizing;

use super::super::SecretInput;
use super::{EndpointKind, Field, OnboardingWizard};
use crate::text_edit::TextField;
use crate::theme::Theme;
use crate::type_scale::TypeScale as _;

impl OnboardingWizard {
    /// The step, the question and a line about it.
    pub(super) fn heading(&self, step: StringKey, title: StringKey, sub: StringKey) -> Div {
        let p = self.env.palette();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .child(self.label(step).text_color(rgb(p.accent)))
            .child(
                div()
                    .mt(px(8.))
                    .fs_2xl()
                    .line_tight()
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.env.t(title)),
            )
            .child(
                div()
                    .mt(px(4.))
                    .fs_md()
                    .line_height(relative(1.6))
                    .italic()
                    .text_color(rgb(p.text2))
                    .child(self.env.t(sub)),
            )
    }

    pub(super) fn label(&self, key: StringKey) -> Div {
        div()
            .fs_sm()
            .line_tight()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(self.env.palette().text2))
            .child(self.env.t(key))
    }

    /// A small line that explains something.
    pub(super) fn note(&self, text: impl Into<SharedString>) -> Div {
        div()
            .fs_xs()
            .line_height(relative(1.5))
            .text_color(rgb(self.env.palette().text2))
            .child(text.into())
    }

    /// The frame of an entry. Only the Letterpress theme draws it.
    pub(super) fn frame(&self, strong: bool) -> Div {
        let p = self.env.palette();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .when(self.env.theme == Theme::Paper, |el| {
                let line = if strong { p.border_strong } else { p.border };
                el.border_1().border_color(rgb(line)).bg(rgb(p.pane))
            })
    }

    /// A square button. `filled` is the one that goes on.
    pub(super) fn button(&self, id: &'static str, label: &str, filled: bool) -> Stateful<Div> {
        let p = self.env.palette();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_none()
            .px(px(14.))
            .py(px(8.))
            .fs_xs()
            .line_tight()
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .cursor_pointer()
            .map(|el| {
                if filled {
                    el.bg(rgb(p.accent))
                        .text_color(rgb(p.on_accent))
                        .hover(|el| el.bg(rgb(p.accent_hover)))
                } else {
                    el.px(px(13.))
                        .py(px(7.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_color(rgb(p.text))
                        .hover(|el| el.bg(rgb(p.hover)))
                }
            })
            .child(label.to_owned())
    }

    /// The button that leads to the next step.
    pub(super) fn next_button(
        &self,
        id: &'static str,
        label: &str,
        enabled: bool,
    ) -> Stateful<Div> {
        let p = self.env.palette();
        if enabled {
            return self.button(id, label, true).px(px(18.)).py(px(9.));
        }
        self.button(id, label, false)
            .px(px(18.))
            .py(px(9.))
            .cursor_default()
            .text_color(rgb(p.text3))
    }

    /// An underlined word that does something.
    pub(super) fn link(&self, id: &'static str, label: &str, color: u32) -> Stateful<Div> {
        let p = self.env.palette();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_none()
            .fs_xs()
            .line_tight()
            .text_color(rgb(color))
            .border_b_1()
            .border_color(rgb(p.border))
            .cursor_pointer()
            .hover(|el| el.text_color(rgb(p.text)))
            .child(label.to_owned())
    }

    /// The note beside the button that goes on.
    pub(super) fn footnote(&self, text: impl Into<SharedString>) -> Div {
        div()
            .min_w_0()
            .fs_xs()
            .line_tight()
            .text_color(rgb(self.env.palette().text3))
            .child(text.into())
    }

    pub(super) fn text_box(
        &self,
        field: Field,
        value: &str,
        placeholder: impl Into<SharedString>,
        cx: &Context<Self>,
        set: impl Fn(&mut Self, &str) + 'static,
    ) -> Div {
        let focus = self.field(field);
        let text = TextField::bound(
            focus,
            value,
            self.env.palette(),
            cx,
            move |view, text, _| set(view, text),
        );
        div()
            .debug_selector(move || format!("ob-field-{field:?}"))
            .w_full()
            .child(text.placeholder(placeholder).square())
    }

    /// A field whose value stays hidden and never leaves its buffer.
    pub(super) fn secret_box(
        &self,
        field: Field,
        value: &Zeroizing<String>,
        placeholder: impl Into<SharedString>,
        cx: &Context<Self>,
        value_of: impl Fn(&mut Self) -> &mut Zeroizing<String> + 'static,
    ) -> Stateful<Div> {
        let input = SecretInput {
            focus: self.field(field),
            chars: value.chars().count(),
            placeholder: placeholder.into(),
            palette: self.env.palette(),
        };
        input
            .render(cx, move |view| &mut **value_of(view))
            .debug_selector(move || format!("ob-field-{field:?}"))
    }

    /// Enter in a text field belongs to the field.
    pub(super) fn enter_in_field(&mut self, field: Field, cx: &mut Context<Self>) {
        match field {
            Field::OpenRouterKey => self.save_key(cx),
            Field::LocalUrl | Field::LocalKey => self.test_endpoint(EndpointKind::Local, cx),
            Field::CustomUrl | Field::CustomKey => self.test_endpoint(EndpointKind::Custom, cx),
            Field::OrgKey => self.save_org_key_current(cx),
            Field::AccountName | Field::Address | Field::Password | Field::Host | Field::Port => {
                self.submit_form(cx);
            }
            _ => {}
        }
    }
}
