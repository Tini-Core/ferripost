//! Native GPUI rendering of the add-account dialog (split from
//! `add_account_dialog.rs` to keep every file well under the crate's
//! 800-line limit). A child module, so it sees the dialog's private fields;
//! the state and events live in the parent.

use crate::type_scale::TypeScale as _;
use std::cell::Cell;

use ferripost_core::i18n::StringKey;
use gpui::{ClickEvent, Context, ElementId, Window, div, prelude::*, px, rgb};

use super::super::input_box;
use super::{AccountKind, AddAccountClose, AddAccountDialog, AddAccountSubmit, SyncRange};

impl gpui::Render for AddAccountDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let ids = Cell::new(0u64);
        let open = self.open;
        let provider = self.provider;
        let busy = self.busy;
        let error = self.error.clone();
        let account_name_empty = self.account_name.trim().is_empty();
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
            .when(open, |el| {
                el.child(
                    div()
                        .id("add-account-scrim")
                        .debug_selector(|| "add-account-scrim".into())
                        .absolute()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::black().opacity(0.32))
                        // Click outside the card closes the dialog.
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                        .child(
                            div()
                                .id("add-account-card-stop")
                                .on_click(|_, _, cx: &mut gpui::App| cx.stop_propagation())
                                .child(render_card(
                                    self,
                                    cx,
                                    &ids,
                                    provider,
                                    busy,
                                    error,
                                    account_name_empty,
                                )),
                        ),
                )
            })
    }
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    dialog: &AddAccountDialog,
    cx: &Context<AddAccountDialog>,
    ids: &Cell<u64>,
    provider: AccountKind,
    busy: bool,
    error: Option<String>,
    account_name_empty: bool,
) -> gpui::Div {
    let p = dialog.env.palette();
    let env = dialog.env;
    let close_id = ids.get();
    ids.set(close_id + 1);
    let mut card = div()
        .debug_selector(|| "add-account-card".into())
        .w(px(448.))
        .flex()
        .flex_col()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.content))
        .p_5()
        .child(
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .fs_base()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(env.t(StringKey::AddAccountTitle)),
                )
                .child(
                    div()
                        .debug_selector(|| "add-account-close".into())
                        .id(ElementId::Integer(close_id))
                        .cursor_pointer()
                        .px_2()
                        .text_color(rgb(p.text3))
                        .hover(|el| el.text_color(rgb(p.text)))
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                        .child("×"),
                ),
        );
    // Provider tabs.
    let tabs = [
        (AccountKind::Gmail, "Gmail"),
        (AccountKind::Microsoft, "Microsoft"),
        (AccountKind::Imap, env.t(StringKey::AddImapGeneric)),
    ];
    card = card.child(
        div()
            .debug_selector(|| "add-account-providers".into())
            .flex()
            .gap_2()
            .children(tabs.iter().map(|(kind, label)| {
                let tab_id = ids.get();
                ids.set(tab_id + 1);
                let active = provider == *kind;
                let kind = *kind;
                div()
                    .debug_selector(move || format!("add-account-provider-{kind:?}"))
                    .id(ElementId::Integer(tab_id))
                    .cursor_pointer()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .fs_md()
                    .when(active, |el| {
                        el.border_color(rgb(p.accent))
                            .bg(rgb(p.accent_subtle))
                            .text_color(rgb(p.accent))
                    })
                    .when(!active, |el| {
                        el.border_color(rgb(p.border)).text_color(rgb(p.text2))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_provider(kind, cx)))
                    .child(label.to_owned())
            })),
    );
    card = card.child(super::super::editable(
        input_box(
            &env,
            env.t(StringKey::AccountNamePh),
            &dialog.account_name,
            false,
            ids,
        ),
        &dialog.inputs[0],
        cx,
        |v| &mut v.account_name,
    ));
    // Sync range chips.
    card = card
        .child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(env.t(StringKey::AddSyncRangeLabel)),
        )
        .child(
            div()
                .debug_selector(|| "add-account-sync".into())
                .flex()
                .flex_wrap()
                .gap_2()
                .children(SyncRange::ALL.iter().map(|range| {
                    let chip_id = ids.get();
                    ids.set(chip_id + 1);
                    let active = dialog.sync_range == *range;
                    let range = *range;
                    div()
                        .id(ElementId::Integer(chip_id))
                        .cursor_pointer()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .fs_xs()
                        .when(active, |el| {
                            el.border_color(rgb(p.accent))
                                .bg(rgb(p.accent_subtle))
                                .text_color(rgb(p.accent))
                        })
                        .when(!active, |el| {
                            el.border_color(rgb(p.border)).text_color(rgb(p.text2))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_sync_range(range, cx);
                        }))
                        .child(env.t(range.label_key()))
                })),
        );
    if provider == AccountKind::Imap {
        card = render_imap_body(dialog, cx, ids, card, busy);
    } else {
        card = render_oauth_body(dialog, cx, ids, card, provider, busy, account_name_empty);
    }
    card.when_some(error, |el, error| {
        el.child(
            div()
                .debug_selector(|| "add-account-error".into())
                .rounded_md()
                .border_1()
                .border_color(rgb(p.danger))
                .bg(rgb(p.danger_subtle))
                .px_3()
                .py_2()
                .fs_md()
                .text_color(rgb(p.danger))
                .child(error),
        )
    })
}

fn render_oauth_body(
    dialog: &AddAccountDialog,
    cx: &Context<AddAccountDialog>,
    ids: &Cell<u64>,
    card: gpui::Div,
    provider: AccountKind,
    busy: bool,
    account_name_empty: bool,
) -> gpui::Div {
    let p = dialog.env.palette();
    let env = dialog.env;
    let (button_key, note_key) = match provider {
        AccountKind::Microsoft => (StringKey::AddMicrosoftButton, StringKey::AddMicrosoftNote),
        _ => (StringKey::AddGoogleButton, StringKey::AddGoogleNote),
    };
    let oauth_id = ids.get();
    ids.set(oauth_id + 1);
    let cancel_id = ids.get();
    ids.set(cancel_id + 1);
    let cancel_oauth_id = ids.get();
    ids.set(cancel_oauth_id + 1);
    card.child(
        div()
            .fs_md()
            .text_color(rgb(p.text2))
            .child(env.t(note_key)),
    )
    .child(
        div()
            .mt_2()
            .flex()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .id(ElementId::Integer(cancel_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .fs_md()
                    .text_color(rgb(p.text2))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(env.t(StringKey::Cancel)),
            )
            .child(
                div()
                    .debug_selector(|| "add-account-oauth".into())
                    .id(ElementId::Integer(oauth_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .fs_md()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .when(busy || account_name_empty, |el| {
                        el.border_1()
                            .border_color(rgb(p.border))
                            .text_color(rgb(p.text3))
                    })
                    .when(!busy && !account_name_empty, |el| {
                        el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                    .child(if busy {
                        env.t(StringKey::AddWaitingForBrowser).to_owned()
                    } else {
                        env.t(button_key).to_owned()
                    }),
            ),
    )
    .when(busy, |el| {
        el.child(
            div()
                .fs_xs()
                .text_color(rgb(p.text3))
                .child(env.t(StringKey::AddBrowserTabNote)),
        )
        .child(
            div()
                .debug_selector(|| "add-account-cancel-oauth".into())
                .id(ElementId::Integer(cancel_oauth_id))
                .cursor_pointer()
                .fs_xs()
                .text_color(rgb(p.accent))
                .hover(|el| el.underline())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel_oauth(cx);
                }))
                .child(env.t(StringKey::Cancel)),
        )
    })
}

fn render_imap_body(
    dialog: &AddAccountDialog,
    cx: &Context<AddAccountDialog>,
    ids: &Cell<u64>,
    card: gpui::Div,
    busy: bool,
) -> gpui::Div {
    let p = dialog.env.palette();
    let env = dialog.env;
    let submit_id = ids.get();
    ids.set(submit_id + 1);
    let cancel_id = ids.get();
    ids.set(cancel_id + 1);
    card.child(super::super::editable(
        input_box(
            &env,
            env.t(StringKey::AddEmailPh),
            &dialog.email,
            false,
            ids,
        ),
        &dialog.inputs[1],
        cx,
        |v| &mut v.email,
    ))
    .child(super::super::editable(
        input_box(
            &env,
            env.t(StringKey::AddPasswordPh),
            &dialog.password,
            true,
            ids,
        ),
        &dialog.inputs[2],
        cx,
        |v| &mut v.password,
    ))
    .child(
        div()
            .flex()
            .gap_2()
            .child(div().flex_1().child(super::super::editable(
                input_box(
                    &env,
                    env.t(StringKey::AddImapHostPh),
                    &dialog.imap_host,
                    false,
                    ids,
                ),
                &dialog.inputs[3],
                cx,
                |v| &mut v.imap_host,
            )))
            .child(div().w(px(80.)).child(super::super::editable(
                input_box(
                    &env,
                    env.t(StringKey::AddPortPh),
                    &dialog.imap_port,
                    false,
                    ids,
                ),
                &dialog.inputs[4],
                cx,
                |v| &mut v.imap_port,
            ))),
    )
    .child(
        div()
            .flex()
            .gap_2()
            .child(div().flex_1().child(super::super::editable(
                input_box(
                    &env,
                    env.t(StringKey::AddSmtpHostPh),
                    &dialog.smtp_host,
                    false,
                    ids,
                ),
                &dialog.inputs[5],
                cx,
                |v| &mut v.smtp_host,
            )))
            .child(div().w(px(80.)).child(super::super::editable(
                input_box(
                    &env,
                    env.t(StringKey::AddPortPh),
                    &dialog.smtp_port,
                    false,
                    ids,
                ),
                &dialog.inputs[6],
                cx,
                |v| &mut v.smtp_port,
            ))),
    )
    .child(
        div()
            .mt_2()
            .flex()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .id(ElementId::Integer(cancel_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .fs_md()
                    .text_color(rgb(p.text2))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(env.t(StringKey::Cancel)),
            )
            .child(
                div()
                    .debug_selector(|| "add-account-submit".into())
                    .id(ElementId::Integer(submit_id))
                    .cursor_pointer()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .fs_md()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .when(busy, |el| {
                        el.border_1()
                            .border_color(rgb(p.border))
                            .text_color(rgb(p.text3))
                    })
                    .when(!busy, |el| {
                        el.bg(rgb(p.accent)).text_color(rgb(p.on_accent))
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                    .child(if busy {
                        env.t(StringKey::AddChecking).to_owned()
                    } else {
                        env.t(StringKey::AddConnect).to_owned()
                    }),
            ),
    )
}
