//! What the add-account dialog looks like. The state and the events live in
//! the parent.

use ferripost_core::i18n::StringKey;
use gpui::{
    AnyElement, Context, Div, FontWeight, SharedString, Window, div, prelude::*, px, relative, rgb,
};

use super::super::SecretInput;
use super::{AccountKind, AddAccountClose, AddAccountDialog, AddAccountSubmit, SyncRange};
use crate::overlays::card::{backdrop, card};
use crate::select::Select;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::{Button, ButtonKind, Look, drop_shadow};

impl gpui::Render for AddAccountDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.address_left.is_none() {
            let left = cx.on_blur(&self.inputs[1].clone(), window, |this, _, cx| {
                this.look_up(cx);
            });
            self.address_left = Some(left);
        }
        let p = self.env.palette();
        let top = window.viewport_size().height * 0.14;
        div()
            .debug_selector(|| "add-account-dialog".into())
            .track_focus(&self.focus)
            .size_full()
            .text_color(rgb(p.text))
            .on_action(cx.listener(|this, _: &AddAccountSubmit, _, cx| this.submit(cx)))
            .on_action(cx.listener(|this, _: &AddAccountClose, _, cx| this.close(cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab" {
                    this.cycle_focus(event.keystroke.modifiers.shift, window, cx);
                    cx.stop_propagation();
                }
            }))
            .when(self.open, |el| {
                el.child(
                    backdrop("add-account-scrim", 0.32)
                        .pt(top)
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                        .child(self.render_card(cx)),
                )
            })
    }
}

impl AddAccountDialog {
    fn look(&self) -> Look {
        Look::new(self.env.theme, self.env.palette())
    }

    fn render_card(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        card("add-account-card", 448., self.look())
            .rounded(self.look().card())
            .border_color(rgb(p.border_strong))
            .shadow(drop_shadow(12., 32., 0.18))
            .p(px(20.))
            .child(
                div()
                    .fs_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.env.t(StringKey::AddAccountTitle)),
            )
            .child(self.render_providers(cx))
            .child(div().mt(px(16.)).child(self.field(
                0,
                &self.account_name,
                StringKey::AccountNamePh,
                cx,
                |v| &mut v.account_name,
            )))
            .child(self.render_sync_range(cx))
            .child(match self.provider {
                AccountKind::Imap => self.render_imap(cx),
                AccountKind::Microsoft => self.render_oauth(
                    StringKey::AddMicrosoftButton,
                    StringKey::AddMicrosoftNote,
                    cx,
                ),
                AccountKind::Gmail => {
                    self.render_oauth(StringKey::AddGoogleButton, StringKey::AddGoogleNote, cx)
                }
            })
    }

    fn render_providers(&self, cx: &Context<Self>) -> Div {
        let (p, look) = (self.env.palette(), self.look());
        let tabs = [
            (AccountKind::Gmail, "Gmail"),
            (AccountKind::Microsoft, "Microsoft"),
            (AccountKind::Imap, self.env.t(StringKey::AddImapGeneric)),
        ];
        let tabs = tabs.map(|(kind, label)| {
            let active = self.provider == kind;
            let id = SharedString::from(format!("add-account-provider-{kind:?}"));
            div()
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .px(px(12.))
                .py(px(6.))
                .rounded(look.control())
                .border_1()
                .fs_sm()
                .cursor_pointer()
                .map(|el| {
                    if active {
                        el.border_color(rgb(p.accent))
                            .bg(rgb(p.accent_subtle))
                            .text_color(rgb(p.accent))
                    } else {
                        el.border_color(rgb(p.border))
                            .text_color(rgb(p.text2))
                            .hover(|el| el.border_color(rgb(p.border_strong)))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_provider(kind, cx)))
                .child(label)
        });
        div()
            .debug_selector(|| "add-account-providers".into())
            .mt(px(16.))
            .flex()
            .gap(px(8.))
            .children(tabs)
    }

    fn render_sync_range(&self, cx: &Context<Self>) -> Div {
        let labels = SyncRange::ALL.map(|range| self.env.t(range.label_key()).into());
        let chosen = SyncRange::ALL.iter().position(|r| *r == self.sync_range);
        let (toggle, pick) = (cx.weak_entity(), cx.weak_entity());
        div()
            .mt(px(12.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .fs_xs()
                    .text_color(rgb(self.env.palette().text2))
                    .child(self.env.t(StringKey::AddSyncRangeLabel)),
            )
            .child(
                Select::new("add-account-sync", self.look(), labels.into())
                    .outlined()
                    .chosen(chosen)
                    .open(self.sync_open)
                    .on_toggle(move |open, _, cx| {
                        let _ = toggle.update(cx, |this, cx| {
                            this.sync_open = open;
                            cx.notify();
                        });
                    })
                    .on_pick(move |i, _, cx| {
                        let _ =
                            pick.update(cx, |this, cx| this.set_sync_range(SyncRange::ALL[i], cx));
                    }),
            )
    }

    fn render_oauth(&self, button: StringKey, note: StringKey, cx: &Context<Self>) -> AnyElement {
        let p = self.env.palette();
        let label = if self.busy {
            StringKey::AddWaitingForBrowser
        } else {
            button
        };
        let ready = !self.busy && !self.account_name.trim().is_empty();
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .fs_sm()
                    .line_height(relative(1.625))
                    .text_color(rgb(p.text2))
                    .child(self.env.t(note)),
            )
            .children(self.render_error())
            .child(self.render_actions("add-account-oauth", label, ready, cx))
            .when(self.busy, |el| {
                el.child(
                    div()
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(self.env.t(StringKey::AddBrowserTabNote)),
                )
            })
            .into_any_element()
    }

    fn render_imap(&self, cx: &Context<Self>) -> AnyElement {
        let label = if self.busy {
            StringKey::AddChecking
        } else {
            StringKey::AddConnect
        };
        let (p, look) = (self.env.palette(), self.look());
        let password = SecretInput {
            focus: &self.inputs[2],
            chars: self.password.chars().count(),
            placeholder: self.env.t(StringKey::AddPasswordPh).into(),
            palette: p,
        };
        let password = password
            .render(cx, |v: &mut Self| &mut *v.password)
            .rounded(look.control())
            .border_color(rgb(p.border_strong))
            .fs_sm();
        let server = |host: Div, port: Div| {
            div()
                .flex()
                .gap(px(8.))
                .child(host.flex_1().min_w_0())
                .child(port.flex_none().w(px(80.)))
        };
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(self.field(1, &self.email, StringKey::AddEmailPh, cx, |v| &mut v.email))
                    .child(password)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(server(
                                self.field(3, &self.imap_host, StringKey::AddImapHostPh, cx, |v| {
                                    &mut v.imap_host
                                }),
                                self.field(4, &self.imap_port, StringKey::AddPortPh, cx, |v| {
                                    &mut v.imap_port
                                }),
                            ))
                            .child(server(
                                self.field(5, &self.smtp_host, StringKey::AddSmtpHostPh, cx, |v| {
                                    &mut v.smtp_host
                                }),
                                self.field(6, &self.smtp_port, StringKey::AddPortPh, cx, |v| {
                                    &mut v.smtp_port
                                }),
                            )),
                    )
                    .children(self.render_lookup()),
            )
            .children(self.render_error().map(|el| el.mt(px(12.))))
            .child(
                self.render_actions("add-account-submit", label, !self.busy, cx)
                    .mt(px(20.)),
            )
            .into_any_element()
    }

    /// Cancel and the button that goes on. While the browser is open, Cancel
    /// also stops waiting for it.
    fn render_actions(
        &self,
        id: &'static str,
        label: StringKey,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let look = self.look();
        let (cancel, submit) = (cx.weak_entity(), cx.weak_entity());
        div()
            .flex()
            .justify_end()
            .gap(px(8.))
            .child(
                Button::new(
                    look,
                    ButtonKind::Outline,
                    "add-account-cancel",
                    self.env.t(StringKey::Cancel),
                )
                .dialog()
                .on_click(move |_, cx| {
                    let _ = cancel.update(cx, |this, cx| this.close(cx));
                }),
            )
            .child(
                Button::new(look, ButtonKind::Primary, id, self.env.t(label))
                    .dialog()
                    .enabled(enabled)
                    .on_click(move |_, cx| {
                        let _ = submit.update(cx, |this, cx| this.submit(cx));
                    }),
            )
    }

    /// What the lookup of the servers found.
    fn render_lookup(&self) -> Option<Div> {
        let p = self.env.palette();
        let (line, warning) = self.lookup.line(self.env.language, &self.imap_host)?;
        let line = div()
            .debug_selector(|| "add-account-servers".into())
            .fs_xs()
            .line_height(relative(1.5))
            .text_color(rgb(if warning { p.warning } else { p.text2 }))
            .child(line);
        Some(line)
    }

    fn render_error(&self) -> Option<Div> {
        let p = self.env.palette();
        let error = self.error.clone()?;
        Some(
            div()
                .debug_selector(|| "add-account-error".into())
                .rounded(self.look().control())
                .border_1()
                .border_color(gpui::Hsla::from(rgb(p.danger)).opacity(0.4))
                .bg(rgb(p.danger_subtle))
                .px(px(12.))
                .py(px(8.))
                .fs_sm()
                .text_color(rgb(p.danger))
                .child(error),
        )
    }

    fn field(
        &self,
        index: usize,
        value: &str,
        placeholder: StringKey,
        cx: &Context<Self>,
        value_of: impl Fn(&mut Self) -> &mut String + 'static,
    ) -> Div {
        let input = TextField::bound(
            &self.inputs[index],
            value,
            self.env.palette(),
            cx,
            move |view, text, _| *value_of(view) = text.to_owned(),
        );
        div()
            .debug_selector(move || format!("add-account-field-{index}"))
            .child(
                input
                    .placeholder(self.env.t(placeholder))
                    .placeholder_color(self.env.palette().text2)
                    .outlined(self.look()),
            )
    }
}
