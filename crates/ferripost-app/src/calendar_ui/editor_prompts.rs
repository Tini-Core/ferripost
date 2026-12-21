//! Inline footer & organizer prompts for `EventEditor`:
//! - `SaveScope` / `DeleteScope` (recurring events)
//! - `SendUpdatePrompt` (`Ask`)
//! - `DeleteConfirm` / `CancelPrompt`
//! - `RemindPrompt`
//! - `PublishPrompt` (Send as information, METHOD:PUBLISH)

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, div, rgb};

use crate::calendar_ui::event_editor::EventEditor;
use crate::calendar_ui::send_preview::{DetailField, field_words, guest_words};
use crate::calendar_ui::types::CalendarEditScope;
use crate::theme::Palette;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorPrompt {
    SaveScope,
    Ask {
        scope: Option<CalendarEditScope>,
        kept: usize,
        fields: Vec<DetailField>,
    },
    DeleteScope,
    DeleteConfirm,
    Cancel {
        scope: Option<CalendarEditScope>,
        guest_count: usize,
        server_sends: bool,
    },
    Remind {
        emails: Vec<String>,
    },
    Publish,
}

fn prompt_card(selector: &'static str, p: &Palette) -> Div {
    div()
        .debug_selector(move || selector.into())
        .mt_3()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        .flex()
        .flex_col()
        .gap_2()
}

pub fn render_prompt(
    editor: &EventEditor,
    prompt: &EditorPrompt,
    window: &gpui::Window,
    cx: &mut Context<EventEditor>,
) -> Div {
    let env = &editor.env;
    let p = env.palette();

    match prompt {
        EditorPrompt::SaveScope | EditorPrompt::DeleteScope => {
            let is_delete = matches!(prompt, EditorPrompt::DeleteScope);
            let title = if is_delete {
                env.t(StringKey::CvScopeDeleteHead)
            } else {
                env.t(StringKey::CvScopeEditHead)
            };
            let btn =
                |label: &'static str, scope: CalendarEditScope, id: &'static str, idx: usize| {
                    div()
                        .id(id)
                        .debug_selector(move || format!("scope-btn-{idx}"))
                        .cursor_pointer()
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .text_xs()
                        .text_color(rgb(p.text))
                        .on_click(cx.listener(move |ed, _, window, cx| {
                            if is_delete {
                                ed.confirm_delete_scope(scope, window, cx);
                            } else {
                                ed.confirm_save_scope(scope, window, cx);
                            }
                        }))
                        .child(label)
                };
            prompt_card("scope-choice", p)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(title),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(btn(
                            env.t(StringKey::CvScopeThis),
                            CalendarEditScope::This,
                            "scope-this",
                            0,
                        ))
                        .child(btn(
                            env.t(StringKey::CvScopeFollowing),
                            CalendarEditScope::Following,
                            "scope-following",
                            1,
                        ))
                        .child(btn(
                            env.t(StringKey::CvScopeAll),
                            CalendarEditScope::All,
                            "scope-all",
                            2,
                        ))
                        .child(
                            div()
                                .id("scope-cancel")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(|ed, _, _, cx| ed.close_prompt(cx)))
                                .child(env.t(StringKey::Cancel)),
                        ),
                )
        }

        EditorPrompt::Ask {
            scope,
            kept,
            fields,
        } => {
            let fields_str = field_words(env, fields, true);
            let who = guest_words(env, *kept);
            let body = if *kept == 1 {
                env.fmt(
                    StringKey::IvAskBody1,
                    &[("fields", &fields_str), ("who", &who)],
                )
            } else {
                env.fmt(
                    StringKey::IvAskBody,
                    &[("fields", &fields_str), ("who", &who)],
                )
            };
            let sc = *scope;
            let has_settings = editor.has_open_invite_settings();

            prompt_card("editor-ask-prompt", p)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(env.t(StringKey::IvAskTitle)),
                )
                .child(div().text_xs().text_color(rgb(p.text2)).child(body))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("ask-send-update")
                                .debug_selector(|| "ask-send-update".into())
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(p.accent))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .on_click(cx.listener(move |ed, _, window, cx| {
                                    ed.submit_save(sc, Some(true), window, cx);
                                }))
                                .child(env.t(StringKey::IvAskSend)),
                        )
                        .child(
                            div()
                                .id("ask-save-silent")
                                .debug_selector(|| "ask-save-silent".into())
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(rgb(p.border))
                                .text_xs()
                                .text_color(rgb(p.text))
                                .on_click(cx.listener(move |ed, _, window, cx| {
                                    ed.submit_save(sc, Some(false), window, cx);
                                }))
                                .child(env.t(StringKey::IvSaveSilent)),
                        )
                        .child(
                            div()
                                .id("ask-cancel")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(|ed, _, _, cx| ed.close_prompt(cx)))
                                .child(env.t(StringKey::Cancel)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::IvAskFoot))
                        .when(has_settings, |el| {
                            el.child(
                                div()
                                    .id("ask-open-settings")
                                    .cursor_pointer()
                                    .text_color(rgb(p.accent))
                                    .on_click(cx.listener(|ed, _, window, cx| {
                                        ed.open_invite_settings(window, cx);
                                    }))
                                    .child(env.t(StringKey::IvAskSettings)),
                            )
                        }),
                )
        }

        EditorPrompt::DeleteConfirm => prompt_card("delete-dialog", p)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text))
                    .child(env.t(StringKey::CvDeleteConfirm)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("delete-confirm")
                            .debug_selector(|| "delete-confirm".into())
                            .cursor_pointer()
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(p.danger))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.on_accent))
                            .on_click(cx.listener(|ed, _, window, cx| {
                                ed.submit_delete(None, false, window, cx);
                            }))
                            .child(env.t(StringKey::CvDelete)),
                    )
                    .child(
                        div()
                            .id("delete-cancel")
                            .debug_selector(|| "delete-cancel".into())
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(|ed, _, _, cx| ed.close_prompt(cx)))
                            .child(env.t(StringKey::Cancel)),
                    ),
            ),

        EditorPrompt::Cancel {
            scope,
            guest_count,
            server_sends,
        } => {
            let who = guest_words(env, *guest_count);
            let title_key = match scope {
                Some(CalendarEditScope::This) => StringKey::IvCancelTitleThis,
                Some(CalendarEditScope::Following) => StringKey::IvCancelTitleFollowing,
                _ => StringKey::IvCancelTitle,
            };
            let body = if *server_sends {
                env.t(StringKey::IvCancelServer).to_owned()
            } else if *guest_count == 1 {
                env.fmt(StringKey::IvCancelBody1, &[("who", &who)])
            } else {
                env.fmt(StringKey::IvCancelBody, &[("who", &who)])
            };
            let sc = *scope;

            prompt_card("editor-cancel-prompt", p)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(env.fmt(title_key, &[("who", &who)])),
                )
                .child(div().text_xs().text_color(rgb(p.text2)).child(body))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("cancel-notify")
                                .debug_selector(|| "cancel-notify".into())
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(p.danger))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .on_click(cx.listener(move |ed, _, window, cx| {
                                    ed.submit_delete(sc, true, window, cx);
                                }))
                                .child(if *server_sends {
                                    env.t(StringKey::IvCancelDelete)
                                } else {
                                    env.t(StringKey::IvCancelNotify)
                                }),
                        )
                        .when(!*server_sends, |el| {
                            el.child(
                                div()
                                    .id("cancel-silent")
                                    .debug_selector(|| "cancel-silent".into())
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py_1()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_xs()
                                    .text_color(rgb(p.text))
                                    .on_click(cx.listener(move |ed, _, window, cx| {
                                        ed.submit_delete(sc, false, window, cx);
                                    }))
                                    .child(env.t(StringKey::IvCancelSilent)),
                            )
                        })
                        .child(
                            div()
                                .id("cancel-keep")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(|ed, _, _, cx| ed.close_prompt(cx)))
                                .child(env.t(StringKey::IvCancelKeep)),
                        ),
                )
        }

        EditorPrompt::Remind { emails } => {
            let who = if emails.len() == 1 {
                emails[0].clone()
            } else {
                guest_words(env, emails.len())
            };
            let title = if emails.len() == 1 {
                env.fmt(StringKey::OtRemindTitle1, &[("who", &who)])
            } else {
                env.fmt(
                    StringKey::OtRemindTitle,
                    &[("n", &emails.len().to_string())],
                )
            };
            let body = if emails.len() == 1 {
                env.fmt(StringKey::OtRemindBody1, &[("who", &who)])
            } else {
                env.fmt(StringKey::OtRemindBody, &[("who", &who)])
            };
            let msg_focused = editor.prompt_msg_focus().is_focused(window);
            let target_emails = emails.clone();

            prompt_card("editor-remind-prompt", p)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(title),
                )
                .child(div().text_xs().text_color(rgb(p.text2)).child(body))
                .child(
                    editor
                        .prompt_msg_buf()
                        .render_box(env.t(StringKey::IvMessage), msg_focused, p)
                        .id("remind-msg-input")
                        .track_focus(editor.prompt_msg_focus())
                        .cursor(gpui::CursorStyle::IBeam)
                        .on_click(cx.listener(|ed, _, window, _| {
                            ed.focus_prompt_msg(window);
                        }))
                        .on_key_down(cx.listener(|ed, ev: &gpui::KeyDownEvent, _, cx| {
                            ed.handle_prompt_msg_key(ev, cx);
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("remind-send-btn")
                                .debug_selector(|| "remind-send-btn".into())
                                .cursor_pointer()
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(p.accent))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.on_accent))
                                .on_click(cx.listener(move |ed, _, window, cx| {
                                    ed.submit_remind(target_emails.clone(), window, cx);
                                }))
                                .child(env.t(StringKey::OtRemindSend)),
                        )
                        .child(
                            div()
                                .id("remind-cancel-btn")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(|ed, _, _, cx| ed.close_prompt(cx)))
                                .child(env.t(StringKey::Cancel)),
                        ),
                )
        }

        EditorPrompt::Publish => {
            let recipients = editor.publish_recipients().to_vec();
            let to_focused = editor.publish_to_focus().is_focused(window);
            let msg_focused = editor.prompt_msg_focus().is_focused(window);
            let can_send =
                !recipients.is_empty() || editor.publish_to_buf().text().trim().contains('@');

            prompt_card("editor-publish-prompt", p)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(env.t(StringKey::OtInfoTitle)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text2))
                        .child(env.t(StringKey::OtInfoBody)),
                )
                .when(!recipients.is_empty(), |el| {
                    el.child(div().flex().flex_wrap().gap_1().children(
                        recipients.iter().enumerate().map(|(i, addr)| {
                            let a = addr.clone();
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(rgb(p.accent_subtle))
                                .text_xs()
                                .text_color(rgb(p.text))
                                .child(addr.clone())
                                .child(
                                    div()
                                        .id(("pub-rm", i))
                                        .cursor_pointer()
                                        .text_color(rgb(p.text3))
                                        .on_click(cx.listener(move |ed, _, _, cx| {
                                            ed.remove_publish_recipient(&a, cx);
                                        }))
                                        .child("×"),
                                )
                        }),
                    ))
                })
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::OtInfoTo)),
                )
                .child(
                    editor
                        .publish_to_buf()
                        .render_box(env.t(StringKey::OtInfoToPh), to_focused, p)
                        .id("publish-to-input")
                        .debug_selector(|| "publish-to-input".into())
                        .track_focus(editor.publish_to_focus())
                        .cursor(gpui::CursorStyle::IBeam)
                        .on_click(cx.listener(|ed, _, window, _| {
                            ed.focus_publish_to(window);
                        }))
                        .on_key_down(cx.listener(|ed, ev: &gpui::KeyDownEvent, _, cx| {
                            ed.handle_publish_to_key(ev, cx);
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::OtInfoMessage)),
                )
                .child(
                    editor
                        .prompt_msg_buf()
                        .render_box(env.t(StringKey::OtInfoMessage), msg_focused, p)
                        .id("publish-msg-input")
                        .track_focus(editor.prompt_msg_focus())
                        .cursor(gpui::CursorStyle::IBeam)
                        .on_click(cx.listener(|ed, _, window, _| {
                            ed.focus_prompt_msg(window);
                        }))
                        .on_key_down(cx.listener(|ed, ev: &gpui::KeyDownEvent, _, cx| {
                            ed.handle_prompt_msg_key(ev, cx);
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("publish-send-btn")
                                .debug_selector(|| "publish-send-btn".into())
                                .px_2p5()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(if can_send { p.accent } else { p.border }))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(if can_send { p.on_accent } else { p.text3 }))
                                .when(can_send, |el| el.cursor_pointer())
                                .on_click(cx.listener(|ed, _, window, cx| {
                                    ed.submit_publish(window, cx);
                                }))
                                .child(env.t(StringKey::OtInfoSend)),
                        )
                        .child(
                            div()
                                .id("publish-cancel-btn")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(rgb(p.text3))
                                .on_click(cx.listener(|ed, _, _, cx| ed.close_prompt(cx)))
                                .child(env.t(StringKey::Cancel)),
                        ),
                )
        }
    }
}
