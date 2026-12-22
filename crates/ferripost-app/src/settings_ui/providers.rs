//! AI ProvidersCard + ProfileEditor CRUD for Settings › Ferris (expert mode)

use ferripost_ai::providers::ApiStyle;
use ferripost_core::i18n::{StringKey, t};
use gpui::{Context, Div, FontWeight, div, prelude::*, px, rgb};
use zeroize::Zeroizing;

use super::SettingsView;
use super::events::SettingsAction;
use super::rows::{MIN_FONT, link_text};
use crate::text_edit::TextField;
use crate::theme::Palette;

#[derive(Clone)]
pub struct ProfileDraft {
    pub editing_id: Option<String>,
    pub name: String,
    pub base_url: String,
    pub api_style: ApiStyle,
    pub is_local: bool,
    pub api_key: Zeroizing<String>,
    pub active_field: usize,
}

impl Default for ProfileDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            name: "Ollama".to_owned(),
            base_url: "http://127.0.0.1:11434/v1".to_owned(),
            api_style: ApiStyle::Chat,
            is_local: true,
            api_key: Zeroizing::new(String::new()),
            active_field: 0,
        }
    }
}

pub fn render_providers_card(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
    let local_only = view.state.local_only;

    let mut card = div()
        .debug_selector(|| "providers-card".into())
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .mt_1();

    for (i, prof) in view.ai_profiles.iter().enumerate() {
        let dimmed = local_only && !prof.is_local;
        let id_edit = prof.id.clone();
        let id_test = prof.id.clone();
        let id_del = prof.id.clone();
        let id_clear = prof.id.clone();
        let can_delete = !prof.builtin && !prof.managed;

        let mut row = div()
            .debug_selector(move || format!("provider-row-{i}"))
            .w_full()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.raised))
            .when(dimmed, |el| el.opacity(0.55))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(MIN_FONT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(p.text))
                                    .child(prof.name.clone()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(rgb(p.border))
                                    .text_size(px(MIN_FONT))
                                    .text_color(rgb(p.text3))
                                    .child(if prof.is_local {
                                        t(lang, StringKey::ProfileLocal)
                                    } else {
                                        t(lang, StringKey::ProfileExternal)
                                    }),
                            )
                            .when(prof.has_key, |el| {
                                el.child(
                                    div()
                                        .text_size(px(MIN_FONT))
                                        .text_color(rgb(p.success))
                                        .child("✓ Key"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(("prof-test", i))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(SettingsAction::TestAiProfile {
                                            id: id_test.clone(),
                                        });
                                    }))
                                    .child(link_text(p, t(lang, StringKey::CalTest), false, false)),
                            )
                            .when(!prof.managed, |el| {
                                el.child(
                                    div()
                                        .id(("prof-edit", i))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |v, _, window, cx| {
                                            v.open_profile_editor(Some(&id_edit), window, cx);
                                        }))
                                        .child(link_text(
                                            p,
                                            t(lang, StringKey::SetEdit),
                                            false,
                                            false,
                                        )),
                                )
                            })
                            .when(prof.has_key && !prof.managed, |el| {
                                el.child(
                                    div()
                                        .id(("prof-clr-key", i))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(SettingsAction::ClearAiProfileKey {
                                                id: id_clear.clone(),
                                            });
                                        }))
                                        .child(link_text(
                                            p,
                                            t(lang, StringKey::ProfileKeyRemove),
                                            true,
                                            false,
                                        )),
                                )
                            })
                            .when(can_delete, |el| {
                                el.child(
                                    div()
                                        .id(("prof-del", i))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(SettingsAction::DeleteAiProfile {
                                                id: id_del.clone(),
                                            });
                                        }))
                                        .child(link_text(
                                            p,
                                            t(lang, StringKey::CvDelete),
                                            true,
                                            false,
                                        )),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.text3))
                    .child(prof.base_url.clone()),
            );

        if let Some(status) = &prof.test_status {
            row = row.child(
                div()
                    .text_size(px(MIN_FONT))
                    .text_color(rgb(p.text2))
                    .child(status.clone()),
            );
        }
        card = card.child(row);
    }

    // Inline ProfileEditor form (create or edit)
    if let Some(draft) = &view.profile_draft {
        let masked = "•".repeat(draft.api_key.chars().count());
        let fields = [
            (0usize, t(lang, StringKey::ProfileName), draft.name.as_str()),
            (
                1usize,
                t(lang, StringKey::ProfileUrl),
                draft.base_url.as_str(),
            ),
            (2usize, t(lang, StringKey::ProfileKey), masked.as_str()),
        ];
        let mut editor = div()
            .debug_selector(|| "profile-editor".into())
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(rgb(p.accent))
            .bg(rgb(p.content))
            .flex()
            .flex_col()
            .gap_2();

        for (fi, label, val) in fields {
            let active = draft.active_field == fi;
            editor = editor.child(
                div()
                    .id(("prof-draft-f", fi))
                    .w_full()
                    .on_key_down(cx.listener(|v, ev: &gpui::KeyDownEvent, _, cx| {
                        v.handle_profile_draft_key(ev, cx);
                    }))
                    .map(|el| {
                        if active && fi < 2 {
                            return el.child(
                                TextField::bound(
                                    &view.profile_editor_focus,
                                    val,
                                    p,
                                    cx,
                                    move |v, text, _| v.set_profile_field(fi, text),
                                )
                                .placeholder(label)
                                .boxed(),
                            );
                        }
                        el.px_2p5()
                            .py_1p5()
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(if active { p.accent } else { p.border }))
                            .bg(rgb(p.raised))
                            .text_sm()
                            .text_color(rgb(if val.is_empty() { p.text3 } else { p.text }))
                            .cursor_text()
                            .when(active, |el| el.track_focus(&view.profile_editor_focus))
                            .on_click(cx.listener(move |v, _, window, cx| {
                                if let Some(d) = &mut v.profile_draft {
                                    d.active_field = fi;
                                }
                                window.focus(&v.profile_editor_focus);
                                cx.notify();
                            }))
                            .child(if val.is_empty() {
                                label.to_owned()
                            } else {
                                val.to_owned()
                            })
                    }),
            );
        }

        let is_chat = draft.api_style == ApiStyle::Chat;
        let is_local = draft.is_local;
        let can_save = !draft.name.trim().is_empty() && !draft.base_url.trim().is_empty();

        editor = editor
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("prof-style-toggle")
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border))
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text2))
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Some(d) = &mut v.profile_draft {
                                    d.api_style = match d.api_style {
                                        ApiStyle::Chat => ApiStyle::Responses,
                                        ApiStyle::Responses => ApiStyle::Chat,
                                    };
                                    cx.notify();
                                }
                            }))
                            .child(if is_chat {
                                t(lang, StringKey::ProfileStyleChat)
                            } else {
                                t(lang, StringKey::ProfileStyleResponses)
                            }),
                    )
                    .child(
                        div()
                            .id("prof-local-toggle")
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(if is_local { p.accent } else { p.border }))
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(if is_local { p.accent } else { p.text2 }))
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Some(d) = &mut v.profile_draft {
                                    d.is_local = !d.is_local;
                                    cx.notify();
                                }
                            }))
                            .child(t(lang, StringKey::ProfileLocal)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .id("prof-save")
                            .debug_selector(|| "prof-save".into())
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgb(if can_save { p.accent } else { p.border }))
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(if can_save { p.on_accent } else { p.text3 }))
                            .when(can_save, |el| {
                                el.cursor_pointer().on_click(cx.listener(|v, _, _, cx| {
                                    v.submit_profile_draft(cx);
                                }))
                            })
                            .child(t(lang, StringKey::CvSave)),
                    )
                    .child(
                        div()
                            .id("prof-cancel")
                            .cursor_pointer()
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text3))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.profile_draft = None;
                                cx.notify();
                            }))
                            .child(t(lang, StringKey::Cancel)),
                    ),
            );

        card = card.child(editor);
    } else {
        card = card.child(
            div()
                .id("prof-add")
                .debug_selector(|| "prof-add".into())
                .cursor_pointer()
                .on_click(cx.listener(|v, _, window, cx| {
                    v.open_profile_editor(None, window, cx);
                }))
                .child(link_text(
                    p,
                    &format!("+ {}", t(lang, StringKey::ProfileAdd)),
                    false,
                    false,
                )),
        );
    }

    card
}
