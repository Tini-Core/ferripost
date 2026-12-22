//! Questions that take the place of the editor's buttons. The form stays
//! visible above them.

use std::rc::Rc;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{App, Context, Div, FontWeight, Stateful, Window, div, px, rgb};

use super::address_input::AddressTarget;
use super::editor_fields::{danger_button, field_label, link_button, scope_button};
use super::event_editor::EventEditor;
use super::send_preview::{SendPreview, field_words, guest_words};
use super::types::CalendarEditScope;
use crate::reader::ReaderEnv;
use crate::text_edit::TextField;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorPrompt {
    SaveScope,
    /// Tell the guests about this change?
    Ask {
        scope: Option<CalendarEditScope>,
    },
    DeleteScope,
    DeleteConfirm,
    /// Delete an event with guests.
    Cancel {
        scope: Option<CalendarEditScope>,
    },
    Remind {
        emails: Vec<String>,
    },
    /// Send the event for information.
    Publish,
}

/// "Only this event / This and following / All events" for a series.
pub fn scope_choice(
    env: &ReaderEnv,
    deleting: bool,
    on_choose: impl Fn(CalendarEditScope, &mut Window, &mut App) + 'static,
    on_cancel: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let look = Look::new(env.theme, env.palette());
    let p = look.palette;
    let head = if deleting {
        StringKey::CvScopeDeleteHead
    } else {
        StringKey::CvScopeEditHead
    };
    let on_choose = Rc::new(on_choose);
    let choices = [
        (
            "scope-btn-0",
            StringKey::CvScopeThis,
            CalendarEditScope::This,
        ),
        (
            "scope-btn-1",
            StringKey::CvScopeFollowing,
            CalendarEditScope::Following,
        ),
        ("scope-btn-2", StringKey::CvScopeAll, CalendarEditScope::All),
    ];
    div()
        .debug_selector(|| "scope-choice".into())
        .child(
            div()
                .mb(px(8.))
                .fs_sm()
                .line_tight()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.accent))
                .child(env.t(head)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(choices.map(|(id, label, scope)| {
                    let on_choose = on_choose.clone();
                    scope_button(id, env.t(label), p)
                        .on_click(move |_, window, cx| on_choose(scope, window, cx))
                })),
        )
        .child(
            div().flex().mt(px(6.)).child(
                look.text_button("scope-cancel", env.t(StringKey::Cancel))
                    .on_click(move |_, window, cx| on_cancel(window, cx)),
            ),
        )
}

pub fn render_prompt(
    editor: &EventEditor,
    prompt: &EditorPrompt,
    cx: &mut Context<EventEditor>,
) -> Div {
    match prompt {
        EditorPrompt::SaveScope => editor_scope_choice(editor, false, cx),
        EditorPrompt::DeleteScope => editor_scope_choice(editor, true, cx),
        EditorPrompt::DeleteConfirm => delete_confirm(editor, cx),
        EditorPrompt::Ask { scope } => ask_prompt(editor, *scope, cx),
        EditorPrompt::Cancel { scope } => cancel_prompt(editor, *scope, cx),
        EditorPrompt::Remind { emails } => remind_prompt(editor, emails, cx),
        EditorPrompt::Publish => publish_prompt(editor, cx),
    }
}

fn editor_scope_choice(editor: &EventEditor, deleting: bool, cx: &mut Context<EventEditor>) -> Div {
    let (choose, cancel) = (cx.weak_entity(), cx.weak_entity());
    scope_choice(
        &editor.env,
        deleting,
        move |scope, window, cx| {
            let _ = choose.update(cx, |editor, cx| {
                if deleting {
                    editor.delete_with_scope(Some(scope), window, cx);
                } else {
                    editor.save_with_scope(Some(scope), window, cx);
                }
            });
        },
        move |_, cx| {
            let _ = cancel.update(cx, |editor, cx| editor.close_prompt(cx));
        },
    )
}

fn delete_confirm(editor: &EventEditor, cx: &mut Context<EventEditor>) -> Div {
    let env = &editor.env;
    let look = Look::new(env.theme, env.palette());
    div()
        .debug_selector(|| "delete-dialog".into())
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .min_w_0()
                .fs_sm()
                .italic()
                .child(env.t(StringKey::CvDeleteConfirm)),
        )
        .child(
            danger_button("delete-confirm", env.t(StringKey::CvDelete), look).on_click(
                cx.listener(|editor, _, window, cx| {
                    editor.submit_delete(None, None, window, cx);
                }),
            ),
        )
        .child(leave_button(
            "delete-cancel",
            env.t(StringKey::Cancel),
            look,
            cx,
        ))
}

/// The text button that goes back to the form.
fn leave_button(
    id: &'static str,
    label: &str,
    look: Look,
    cx: &mut Context<EventEditor>,
) -> Stateful<Div> {
    look.text_button(id, label)
        .on_click(cx.listener(|editor, _, _, cx| editor.close_prompt(cx)))
}

/// The frame of a question. It covers the whole foot of the editor.
fn question(id: &'static str, title: String, body: String, danger: bool, look: Look) -> Div {
    let p = look.palette;
    div()
        .debug_selector(move || id.into())
        .mt(px(-10.))
        .mx(px(-18.))
        .mb(px(-12.))
        .px(px(18.))
        .py(px(12.))
        .border_t(px(3.))
        .border_color(rgb(if danger { p.danger } else { p.accent }))
        .bg(rgb(p.pane))
        .child(
            div()
                .fs_base()
                .line_height(gpui::relative(1.3))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(p.text))
                .child(title),
        )
        .child(
            div()
                .mt(px(5.))
                .mb(px(10.))
                .fs_sm()
                .line_height(gpui::relative(1.5))
                .text_color(rgb(p.text2))
                .child(body),
        )
}

fn actions() -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.))
        .gap_y(px(8.))
}

fn ask_prompt(
    editor: &EventEditor,
    scope: Option<CalendarEditScope>,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let look = Look::new(env.theme, env.palette());
    let p = look.palette;
    let (to, fields) = match editor.current_preview() {
        SendPreview::Ask { to, fields } => (to, fields),
        _ => Default::default(),
    };
    let body = if to.len() == 1 {
        StringKey::IvAskBody1
    } else {
        StringKey::IvAskBody
    };
    let body = env.fmt(
        body,
        &[
            ("fields", &field_words(env, &fields, true)),
            ("who", &guest_words(env, &to, &editor.guest_names())),
        ],
    );
    let title = env.t(StringKey::IvAskTitle).to_owned();
    let [tell, silent] = [true, false].map(|tell| {
        cx.listener(
            move |editor: &mut EventEditor, _: &gpui::ClickEvent, window, cx| {
                editor.submit_save(scope, Some(tell), window, cx);
            },
        )
    });
    question("editor-ask-prompt", title, body, false, look)
        .child(
            actions()
                .child(
                    look.small_primary("ask-send-update", env.t(StringKey::IvAskSend), true)
                        .track_focus(&editor.prompt_focus)
                        .on_click(tell),
                )
                .child(
                    scope_button("ask-save-silent", env.t(StringKey::IvSaveSilent), p)
                        .on_click(silent),
                )
                .child(leave_button(
                    "ask-cancel",
                    env.t(StringKey::Cancel),
                    look,
                    cx,
                )),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(4.))
                .mt(px(9.))
                .fs_xs()
                .line_tight()
                .text_color(rgb(p.text2))
                .child(env.t(StringKey::IvAskFoot))
                .child(
                    link_button("ask-open-settings", env.t(StringKey::IvAskSettings), p).on_click(
                        cx.listener(|editor, _, window, cx| {
                            editor.open_invite_settings(window, cx);
                        }),
                    ),
                ),
        )
}

fn cancel_prompt(
    editor: &EventEditor,
    scope: Option<CalendarEditScope>,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let look = Look::new(env.theme, env.palette());
    let guests = editor.guests_to_cancel();
    let server_sends = editor.server_sends();
    let who = guest_words(env, &guests, &editor.guest_names());
    let title = match scope {
        Some(CalendarEditScope::This) => StringKey::IvCancelTitleThis,
        Some(CalendarEditScope::Following) => StringKey::IvCancelTitleFollowing,
        _ => StringKey::IvCancelTitle,
    };
    let body = match guests.len() {
        _ if server_sends => StringKey::IvCancelServer,
        1 => StringKey::IvCancelBody1,
        _ => StringKey::IvCancelBody,
    };
    let (title, body) = (
        env.fmt(title, &[("who", &who)]),
        env.fmt(body, &[("who", &who)]),
    );
    let notify = if server_sends {
        StringKey::IvCancelDelete
    } else {
        StringKey::IvCancelNotify
    };
    question("editor-cancel-prompt", title, body, true, look)
        .when(!server_sends, |el| {
            el.child(message_field(editor, StringKey::IvMessage, cx))
        })
        .child(
            actions()
                .child(
                    danger_button("cancel-notify", env.t(notify), look).on_click(cx.listener(
                        move |editor, _, window, cx| {
                            let notify = (!server_sends).then_some(true);
                            editor.submit_delete(scope, notify, window, cx);
                        },
                    )),
                )
                .when(!server_sends, |el| {
                    el.child(
                        scope_button(
                            "cancel-silent",
                            env.t(StringKey::IvCancelSilent),
                            look.palette,
                        )
                        .on_click(cx.listener(
                            move |editor, _, window, cx| {
                                editor.submit_delete(scope, Some(false), window, cx);
                            },
                        )),
                    )
                })
                .child(
                    leave_button("cancel-keep", env.t(StringKey::IvCancelKeep), look, cx)
                        .track_focus(&editor.prompt_focus),
                ),
        )
}

fn remind_prompt(editor: &EventEditor, emails: &[String], cx: &mut Context<EventEditor>) -> Div {
    let env = &editor.env;
    let look = Look::new(env.theme, env.palette());
    let who = guest_words(env, emails, &editor.guest_names());
    let title = if emails.len() <= 2 {
        env.fmt(StringKey::OtRemindTitle1, &[("who", &who)])
    } else {
        env.fmt(
            StringKey::OtRemindTitle,
            &[("n", &emails.len().to_string())],
        )
    };
    let body = if emails.len() == 1 {
        StringKey::OtRemindBody1
    } else {
        StringKey::OtRemindBody
    };
    let to = emails.to_vec();
    question(
        "editor-remind-prompt",
        title,
        env.fmt(body, &[("who", &who)]),
        false,
        look,
    )
    .child(message_field(editor, StringKey::IvMessage, cx))
    .child(
        actions()
            .child(
                look.small_primary("remind-send-btn", env.t(StringKey::OtRemindSend), true)
                    .track_focus(&editor.prompt_focus)
                    .on_click(cx.listener(move |editor, _, window, cx| {
                        editor.submit_remind(&to, window, cx);
                    })),
            )
            .child(leave_button(
                "remind-cancel-btn",
                env.t(StringKey::Cancel),
                look,
                cx,
            )),
    )
}

fn publish_prompt(editor: &EventEditor, cx: &mut Context<EventEditor>) -> Div {
    let env = &editor.env;
    let look = Look::new(env.theme, env.palette());
    let p = look.palette;
    let to = editor.information_recipients();
    let can_send = !to.is_empty();
    let chips = to.iter().enumerate().map(|(i, address)| {
        let remove = address.clone();
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(7.))
            .pr(px(2.))
            .py(px(1.))
            .rounded(look.small())
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.hover))
            .fs_xs()
            .line_tight()
            .child(address.clone())
            .child(
                div()
                    .id(("publish-remove", i))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(20.))
                    .fs_sm()
                    .text_color(rgb(p.text2))
                    .hover(|el| el.text_color(rgb(p.text)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        editor.remove_information_recipient(&remove, cx);
                    }))
                    .child("×"),
            )
    });
    let chips = div()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .mb(px(4.))
        .children(chips);
    question(
        "editor-publish-prompt",
        env.t(StringKey::OtInfoTitle).to_owned(),
        env.t(StringKey::OtInfoBody).to_owned(),
        false,
        look,
    )
    .child(
        div()
            .mb(px(10.))
            .child(field_label(env, StringKey::OtInfoTo, false))
            .when(can_send, |el| el.child(chips))
            .child(editor.render_address_input(
                AddressTarget::Information,
                env.t(StringKey::OtInfoToPh),
                cx,
            )),
    )
    .child(message_field(editor, StringKey::OtInfoMessage, cx))
    .child(
        actions()
            .child(
                look.small_primary("publish-send-btn", env.t(StringKey::OtInfoSend), can_send)
                    .when(can_send, |el| {
                        el.on_click(cx.listener(|editor, _, window, cx| {
                            editor.submit_publish(window, cx);
                        }))
                    }),
            )
            .child(leave_button(
                "publish-cancel-btn",
                env.t(StringKey::Cancel),
                look,
                cx,
            )),
    )
}

/// The optional text that goes out with the mail.
fn message_field(editor: &EventEditor, label: StringKey, cx: &mut Context<EventEditor>) -> Div {
    let env = &editor.env;
    let input = TextField::bound(
        &editor.prompt_msg_focus,
        &editor.prompt_msg_text,
        env.palette(),
        cx,
        |editor, text, _| editor.prompt_msg_text = text.to_owned(),
    );
    div()
        .mb(px(10.))
        .child(field_label(env, label, true))
        .child(
            div()
                .debug_selector(|| "prompt-message".into())
                .fs_sm()
                .child(input.multiline().max_chars(2000).compact().min_height(54.)),
        )
}
