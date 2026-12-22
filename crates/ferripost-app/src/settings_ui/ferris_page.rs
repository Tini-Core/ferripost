//! Settings › Ferris: on/off and where it thinks, what it does, dictation, and
//! the expert sections (providers, per-task models, fine-tuning).
//!
//! . The OpenRouter key field
//! is write-only: it stores into [`Zeroizing`] and never echoes a saved key.

use gpui::{AnyElement, Context, IntoElement, SharedString, Window, div, prelude::*, px, rgb};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::theme::Palette;

use super::rows::{
    MIN_FONT, NoteTone, StatusTone, link_text, note_line, org_locked_badge, page_head,
    section_header, segment, segmented_track, setting_row, status_line, switch_track,
};
use super::text_field::Edit;
use super::{FerrisMode, SettingsState, SettingsView};

/// The follow-up wait days (`WAIT_DAYS`).
pub const WAIT_DAYS: [u32; 7] = [2, 3, 5, 7, 10, 14, 21];

/// Save the OpenRouter API key: validate the buffer in place (no unzeroized
/// copy), mark the key as saved, and clear the field. The saved key is never
/// rendered back. The `Zeroizing` buffer is wiped on clear.
fn save_api_key(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    // Validate via &str — no plain String copy of the secret is made.
    let valid = {
        let key = view.api_key.content();
        key.starts_with("sk-or-") && key.len() > 14
    };
    let saved = valid
        && view.registry.as_ref().is_some_and(|registry| {
            registry
                .set_profile_key("openrouter", view.api_key.content())
                .is_ok()
        });
    view.state.openrouter_save_failed = !saved;
    if saved {
        view.state.openrouter_has_key = true;
        view.state.openrouter_editing = false;
        view.api_key.clear();
    }
    cx.notify();
}

/// A toggle row: label left, switch right.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    s: &SettingsState,
    p: &'static Palette,
    id: &str,
    label: &str,
    desc: Option<&str>,
    expert: bool,
    checked: bool,
    on_toggle: impl Fn(&mut SettingsView) + 'static + Clone,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let control = div()
        .id(SharedString::from(format!("toggle-{id}")))
        .cursor_pointer()
        .on_click(cx.listener(move |view, _, _, cx| {
            on_toggle(view);
            cx.notify();
        }))
        .child(switch_track(p, s.theme, checked, false))
        .into_any_element();
    setting_row(
        p,
        s.language,
        id,
        label,
        desc,
        expert,
        s.focused_setting == id,
        Some(control),
        None,
    )
    .into_any_element()
}

/// Render Ferris page.
pub fn render(
    view: &SettingsView,
    p: &'static Palette,
    _window: &mut Window,
    cx: &mut Context<SettingsView>,
    api_key_display: &SharedString,
    api_key_focus: &gpui::FocusHandle,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let expert = s.expert;
    let mode = s.ferris_mode;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetFerris),
        t(lang, StringKey::SetFerrisSub),
    ));

    // ── Status banner ───────────────────────────────────────────
    let (tone, title, default_detail) = match mode {
        FerrisMode::Off => (
            StatusTone::Off,
            t(lang, StringKey::SetFerrisOffTitle),
            Some(t(lang, StringKey::SetFerrisOffDetail)),
        ),
        FerrisMode::Local => (
            StatusTone::Ok,
            t(lang, StringKey::SetFerrisWorkingLocal),
            None,
        ),
        FerrisMode::Cloud => (
            StatusTone::Cloud,
            t(lang, StringKey::SetFerrisWorkingCloud),
            None,
        ),
    };
    let tone = match s.ferris_health_ok {
        Some(false) if mode != FerrisMode::Off => StatusTone::Down,
        _ => tone,
    };
    let detail = s.ferris_health_detail.as_deref().or(default_detail);
    let test_action = div()
        .id("ferris-test")
        .debug_selector(|| "ferris-test".into())
        .when(!s.ferris_testing, |el| {
            el.cursor_pointer().on_click(cx.listener(|view, _, _, cx| {
                view.state.ferris_testing = true;
                cx.emit(super::events::SettingsAction::TestFerrisHealth);
                cx.notify();
            }))
        })
        .child(link_text(
            p,
            t(
                lang,
                if s.ferris_testing {
                    StringKey::SetChecking
                } else {
                    StringKey::SetTest
                },
            ),
            false,
            s.ferris_testing,
        ))
        .into_any_element();
    page = page.child(status_line(p, tone, title, detail, Some(test_action)));

    // ── Where Ferris runs ──────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetFerrisWhereHead),
        false,
    ));
    let mode_options: Vec<AnyElement> = [
        (FerrisMode::Off, StringKey::SetFerrisOff),
        (FerrisMode::Local, StringKey::SetFerrisLocal),
        (FerrisMode::Cloud, StringKey::SetFerrisCloud),
    ]
    .into_iter()
    .map(|(m, label_key)| {
        let selected = mode == m;
        div()
            .id(SharedString::from(
                format!("ferris-mode-{m:?}").to_lowercase(),
            ))
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.state.ferris_mode = m;
                cx.emit(super::events::SettingsAction::SwitchFerrisMode(m));
                cx.notify();
            }))
            .child(segment(p, s.theme, t(lang, label_key), selected, false))
            .into_any_element()
    })
    .collect();
    let where_desc = match mode {
        FerrisMode::Off => t(lang, StringKey::SetFerrisWhereOff),
        FerrisMode::Local => t(lang, StringKey::SetFerrisWhereLocal),
        FerrisMode::Cloud => t(lang, StringKey::SetFerrisWhereCloud),
    };
    page = page.child(
        setting_row(
            p,
            lang,
            "ferrisMode",
            t(lang, StringKey::SetFerrisWhere),
            Some(where_desc),
            false,
            s.focused_setting == "ferrisMode",
            Some(segmented_track(p, s.theme, mode_options).into_any_element()),
            None,
        )
        .into_any_element(),
    );
    if mode == FerrisMode::Cloud && s.local_only {
        page = page.child(note_line(
            p,
            t(lang, StringKey::SetCloudLocalOnly),
            NoteTone::Danger,
        ));
    }

    // OpenRouter key row (cloud mode): write-only, never echoes a saved key.
    if mode == FerrisMode::Cloud {
        let key_control: AnyElement = if s.openrouter_has_key && !s.openrouter_editing {
            div()
                .id("or-replace")
                .cursor_pointer()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.openrouter_editing = true;
                    cx.notify();
                }))
                .child(link_text(p, t(lang, StringKey::SetReplace), false, false))
                .into_any_element()
        } else {
            // The write-only key field: masked bullets, Zeroizing buffer.
            // Clicking focuses it; keystrokes route to `api_key.apply_key`.
            // The display string and focus handle come from the caller (the
            // render function only holds `&SettingsState`, not the view).
            div()
                .id("or-key-field")
                .debug_selector(|| "or-key-field".into())
                .track_focus(api_key_focus)
                .cursor(gpui::CursorStyle::IBeam)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_api_key(window, cx);
                }))
                .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                    // ⌘V pastes clipboard text into the key field.
                    if event.keystroke.modifiers.platform && event.keystroke.key == "v" {
                        let pasted = cx.read_from_clipboard().and_then(|item| item.text());
                        if let Some(text) = pasted
                            && view.api_key.apply_paste(&text) == Edit::Changed
                        {
                            cx.notify();
                        }
                        cx.stop_propagation();
                        return;
                    }
                    match view.api_key.apply_key(event) {
                        Edit::Changed => {
                            cx.stop_propagation();
                            cx.notify();
                        }
                        Edit::Submitted => save_api_key(view, cx),
                        // Esc is handled by the SettingsEsc action (bindings
                        // dispatch before key-down listeners).
                        Edit::Cancelled | Edit::Ignored => {}
                    }
                }))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .min_h(px(28.))
                        .px_2()
                        .py_1()
                        .rounded(px(crate::chrome::control_radius(s.theme)))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.content))
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text3))
                        .child(api_key_display.clone()),
                )
                .child(
                    div()
                        .id("or-key-save")
                        .cursor_pointer()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            save_api_key(view, cx);
                        }))
                        .child(link_text(p, t(lang, StringKey::Save), false, false)),
                )
                .into_any_element()
        };
        page = page.child(
            setting_row(
                p,
                lang,
                "openrouterKey",
                t(lang, StringKey::SetOrKey),
                Some(t(
                    lang,
                    if s.openrouter_has_key {
                        StringKey::SetOrKeySaved
                    } else {
                        StringKey::SetOrKeyDesc
                    },
                )),
                false,
                s.focused_setting == "openrouterKey",
                Some(key_control),
                None,
            )
            .into_any_element(),
        );
    }

    if s.openrouter_save_failed {
        let message = match lang {
            ferripost_core::Language::En => {
                "Could not save the key. Check the key and Keychain access."
            }
            ferripost_core::Language::De => {
                "Schlüssel konnte nicht gespeichert werden. Prüfe den Schlüssel und den Schlüsselbundzugriff."
            }
        };
        page = page.child(note_line(p, message, NoteTone::Danger));
    }

    // ── Duties (only when Ferris is on) ────────────────────────
    if mode != FerrisMode::Off {
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetFerrisDoesHead),
            false,
        ));
        page = page.child(note_line(
            p,
            t(lang, StringKey::SetFerrisAlwaysOn),
            NoteTone::Plain,
        ));
        page = page.child(toggle_row(
            s,
            p,
            "tasksAuto",
            t(lang, StringKey::SetTasksAuto),
            Some(t(lang, StringKey::SetTasksAutoDesc)),
            false,
            s.tasks_auto,
            |view| view.state.tasks_auto = !view.state.tasks_auto,
            cx,
        ));
        page = page.child(toggle_row(
            s,
            p,
            "followups",
            t(lang, StringKey::SetFollowups),
            Some(t(lang, StringKey::SetFollowupsDesc)),
            false,
            s.followups,
            |view| view.state.followups = !view.state.followups,
            cx,
        ));
        if s.followups {
            let days_label = ferripost_core::i18n::fmt(
                lang,
                StringKey::FollowupDays,
                &[("n", &s.followup_days.to_string())],
            );
            let cur_idx = WAIT_DAYS
                .iter()
                .position(|d| *d == s.followup_days)
                .unwrap_or(1);
            let next_days = WAIT_DAYS[(cur_idx + 1) % WAIT_DAYS.len()];
            page = page.child(
                setting_row(
                    p,
                    lang,
                    "followupDays",
                    t(lang, StringKey::SetRemindAfter),
                    None,
                    false,
                    s.focused_setting == "followupDays",
                    Some(
                        div()
                            .id("followup-days")
                            .debug_selector(|| "followup-days".into())
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.raised))
                            .text_size(px(MIN_FONT))
                            .text_color(rgb(p.text))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.state.followup_days = next_days;
                                cx.notify();
                            }))
                            .child(days_label)
                            .into_any_element(),
                    ),
                    None,
                )
                .into_any_element(),
            );
        }
        page = page.child(toggle_row(
            s,
            p,
            "draftCalendar",
            t(lang, StringKey::SetDraftCalendar),
            Some(t(lang, StringKey::SetDraftCalendarDesc)),
            false,
            s.draft_calendar,
            |view| view.state.draft_calendar = !view.state.draft_calendar,
            cx,
        ));
    }

    // ── Dictation ───────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetDictationHead),
        false,
    ));
    let dictation_desc = if s.dictation_apple {
        t(lang, StringKey::SetDictationAppleDesc)
    } else {
        t(lang, StringKey::SetDictationProviderDesc)
    };
    let provider_choice_label = match lang {
        Language::De => "KI-Anbieter",
        Language::En => "AI provider",
    };
    let dictation_options: Vec<AnyElement> = [
        (true, t(lang, StringKey::SetDictationApple)),
        (false, provider_choice_label),
    ]
    .into_iter()
    .map(|(apple, label)| {
        let selected = s.dictation_apple == apple;
        div()
            .id(if apple {
                "dictation-apple"
            } else {
                "dictation-provider"
            })
            .cursor_pointer()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.state.dictation_apple = apple;
                let prof_id = if apple {
                    "apple".to_owned()
                } else {
                    view.ai_profiles
                        .iter()
                        .find(|pr| pr.is_local)
                        .or_else(|| view.ai_profiles.first())
                        .map(|pr| pr.id.clone())
                        .unwrap_or_default()
                };
                view.set_task_assignment_local("stt", &prof_id, "");
                cx.emit(super::events::SettingsAction::SetTaskModel {
                    task: "stt".to_owned(),
                    profile_id: prof_id,
                    model: String::new(),
                });
                cx.notify();
            }))
            .child(segment(p, s.theme, label, selected, false))
            .into_any_element()
    })
    .collect();
    page = page.child(
        setting_row(
            p,
            lang,
            "dictation",
            t(lang, StringKey::SetDictation),
            Some(dictation_desc),
            false,
            s.focused_setting == "dictation",
            Some(segmented_track(p, s.theme, dictation_options).into_any_element()),
            None,
        )
        .into_any_element(),
    );

    // ── Expert: Providers ───────────────────────────────────────
    if expert {
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetProvidersHead),
            true,
        ));
        // Org-managed profiles lock their URL/style/name.
        let managed = !ferripost_core::ORG_CONFIG.ai_profiles.is_empty();
        let lock_badge = if managed {
            Some(org_locked_badge(p, lang).into_any_element())
        } else {
            None
        };
        page = page.child(
            setting_row(
                p,
                lang,
                "providers",
                t(lang, StringKey::SetProvidersHead),
                None,
                true,
                s.focused_setting == "providers",
                lock_badge,
                Some(super::providers::render_providers_card(view, p, cx).into_any_element()),
            )
            .into_any_element(),
        );

        // ── Expert: per-task models ─────────────────────────────
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetModelsHead),
            true,
        ));
        for (id, task, label, desc) in [
            (
                "modelSort",
                "triage",
                StringKey::SetModelSort,
                StringKey::SetModelSortDesc,
            ),
            (
                "modelWrite",
                "draft",
                StringKey::SetModelWrite,
                StringKey::SetModelWriteDesc,
            ),
            (
                "modelDecision",
                "decision",
                StringKey::SetModelDecision,
                StringKey::SetModelDecisionDesc,
            ),
        ] {
            page = page.child(
                setting_row(
                    p,
                    lang,
                    id,
                    t(lang, label),
                    Some(t(lang, desc)),
                    true,
                    s.focused_setting == id,
                    Some(
                        super::task_models::render_task_model_picker(view, task, p, cx)
                            .into_any_element(),
                    ),
                    None,
                )
                .into_any_element(),
            );
        }

        // ── Expert: dictation model ─────────────────────────────
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetModelDictationHead),
            true,
        ));
        page = page.child(
            setting_row(
                p,
                lang,
                "modelDictation",
                t(lang, StringKey::SetModelDictationHead),
                None,
                true,
                s.focused_setting == "modelDictation",
                Some(
                    super::task_models::render_task_model_picker(view, "stt", p, cx)
                        .into_any_element(),
                ),
                None,
            )
            .into_any_element(),
        );

        // ── Expert: fine-tuning ─────────────────────────────────
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetFineTuningHead),
            true,
        ));
        page = page.child(toggle_row(
            s,
            p,
            "zdr",
            t(lang, StringKey::SetZdr),
            Some(t(lang, StringKey::SetZdrDesc)),
            true,
            s.zdr_only,
            |view| view.state.zdr_only = !view.state.zdr_only,
            cx,
        ));
        page = page.child(toggle_row(
            s,
            p,
            "localThinking",
            t(lang, StringKey::SetLocalThinking),
            Some(t(lang, StringKey::SetLocalThinkingDesc)),
            true,
            s.local_thinking,
            |view| view.state.local_thinking = !view.state.local_thinking,
            cx,
        ));
        let search_status = if view.task_models.embeddings_ready {
            "ONNX ready"
        } else if s.local_only {
            "Local only"
        } else {
            "On demand"
        };
        page = page.child(
            setting_row(
                p,
                lang,
                "searchModel",
                t(lang, StringKey::SetSearchModel),
                None,
                true,
                s.focused_setting == "searchModel",
                Some(
                    div()
                        .id("search-model")
                        .text_size(px(MIN_FONT))
                        .text_color(rgb(p.text2))
                        .child(search_status)
                        .into_any_element(),
                ),
                None,
            )
            .into_any_element(),
        );
    }

    let _ = Edit::Ignored;
    page.into_any_element()
}
