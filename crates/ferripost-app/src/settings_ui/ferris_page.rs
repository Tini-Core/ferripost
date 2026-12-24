//! Settings › Ferris: on/off and where it thinks, what it does, dictation, and
//! the expert sections (providers, per-task models, fine-tuning).
//!
//! . The OpenRouter key field
//! is write-only: it stores into [`Zeroizing`] and never echoes a saved key.

use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
    relative, rgb,
};

use ferripost_ai::dictation::LOCAL;
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::chrome::ai_status::AiHealthState;
use crate::theme::Palette;
use crate::views::DraftBlock;

use super::events::{AiAction, ModelState, SettingsAction};
use super::rows::{
    NoteTone, StatusTone, block_row, help, link_text, note_line, org_locked_badge, page_head,
    plain_button, section_header, segment, segmented_track, setting_row, status_line, sub_row,
    switch_track,
};
use super::task_models::{ModelTask, task_model_row};
use super::text_field::Edit;
use super::{FerrisMode, SettingsState, SettingsView};

/// The follow-up wait days (`WAIT_DAYS`).
pub const WAIT_DAYS: [u32; 7] = [2, 3, 5, 7, 10, 14, 21];

/// Hands the typed OpenRouter key over. The field is wiped once it is saved.
fn save_api_key(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let key = zeroize::Zeroizing::new(view.api_key.content().trim().to_owned());
    cx.emit(SettingsAction::Ai(AiAction::SaveOpenRouterKey(key)));
}

/// The server that Ferris writes with, unless it is OpenRouter.
fn server_row(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Option<Div> {
    let s = &view.state;
    let lang = s.language;
    let writer = &view.task_models.draft_profile;
    let profile = view.ai_profiles.iter().find(|p| p.id == *writer)?;
    if profile.builtin || s.ferris_mode == FerrisMode::Off {
        return None;
    }
    let url = url::Url::parse(&profile.base_url).ok();
    let host = url.as_ref().and_then(|url| {
        let host = url.host_str()?;
        Some(
            url.port()
                .map_or(host.to_owned(), |port| format!("{host}:{port}")),
        )
    });
    let host = host.unwrap_or_else(|| profile.base_url.clone());
    let (label, desc) = if s.ferris_mode == FerrisMode::Local {
        (
            fmt(lang, StringKey::SetServerLocal, &[("name", &profile.name)]),
            fmt(lang, StringKey::SetServerLocalDesc, &[("host", &host)]),
        )
    } else {
        (profile.name.clone(), host)
    };
    let change = div()
        .id("server-change")
        .debug_selector(|| "server-change".into())
        .cursor_pointer()
        .on_click(cx.listener(|view, _, _, cx| {
            let entry = super::search::SETTINGS_INDEX
                .iter()
                .find(|entry| entry.id == "providers");
            if let Some(entry) = entry {
                view.open_entry(entry, cx);
            }
        }))
        .child(link_text(p, t(lang, StringKey::SetChange), false, false));
    Some(setting_row(
        p,
        lang,
        "server",
        &label,
        Some(&desc),
        false,
        s.focused_setting == "server",
        Some(change.into_any_element()),
        None,
    ))
}

/// Who writes down what is said: the speech model or Apple on this Mac, or a
/// provider.
fn dictation_row(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let s = &view.state;
    let lang = s.language;
    let current = match view.task_models.stt_profile.as_str() {
        "" => LOCAL,
        id => id,
    };
    let mut ids = vec![LOCAL.to_owned()];
    let mut names: Vec<SharedString> = vec![t(lang, StringKey::SetDictationLocal).into()];
    if view.apple_available || current == "apple" {
        ids.push("apple".to_owned());
        names.push(t(lang, StringKey::SetDictationApple).into());
    }
    for profile in &view.ai_profiles {
        if !s.local_only || profile.on_device() || profile.id == current {
            ids.push(profile.id.clone());
            names.push(profile.name.clone().into());
        }
    }
    let desc = if current == LOCAL {
        StringKey::SetDictationLocalDesc
    } else if current == "apple" {
        StringKey::SetDictationAppleDesc
    } else if view.block_text(ModelTask::Dictate).is_some() {
        StringKey::SetDictationBlocked
    } else {
        StringKey::SetDictationProviderDesc
    };
    let chosen = ids.iter().position(|id| id == current);
    let choice = view.select("dictation-choice", p, names, chosen, cx, move |v, i, cx| {
        v.choose_provider(ModelTask::Dictate, &ids[i], cx);
    });
    setting_row(
        p,
        lang,
        "dictation",
        t(lang, StringKey::SetDictation),
        Some(t(lang, desc)),
        false,
        s.focused_setting == "dictation",
        Some(choice.into_any_element()),
        (current == LOCAL).then(|| speech_model_line(view, p, cx)),
    )
}

/// Whether the speech model is there, and the button that fetches it.
fn speech_model_line(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    use StringKey::*;
    let lang = view.state.language;
    let (line, button) = match view.speech_model {
        ModelState::Ready => (SpeechReady, None),
        ModelState::Downloading => (SpeechDownloading, None),
        ModelState::Missing if view.state.local_only => (SpeechMissingLocal, Some(SpeechDownload)),
        ModelState::Missing => (SpeechMissing, Some(SpeechDownload)),
        ModelState::DownloadFailed => (SpeechFailed, Some(SpeechDownload)),
        ModelState::Broken => (SpeechBroken, Some(SpeechDownload)),
    };
    div()
        .debug_selector(|| "speech-model".into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .child(help(p, t(lang, line)))
        .children(button.map(|label| {
            plain_button(p, "download-speech-model", t(lang, label), true).on_click(cx.listener(
                |_, _, _, cx| {
                    cx.emit(SettingsAction::Ai(AiAction::DownloadSpeechModel));
                },
            ))
        }))
        .into_any_element()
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
        .child(switch_track(p, checked, false))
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

/// Whether Ferris works, and with what.
fn status(view: &SettingsView) -> (StatusTone, String, String) {
    let s = &view.state;
    let lang = s.language;
    if s.ferris_mode == FerrisMode::Off {
        return (
            StatusTone::Off,
            t(lang, StringKey::SetFerrisOffTitle).to_owned(),
            t(lang, StringKey::SetFerrisOffDetail).to_owned(),
        );
    }
    let models = &view.task_models;
    let writer = view
        .ai_profiles
        .iter()
        .find(|p| p.id == models.draft_profile)
        .map_or("", |p| p.name.as_str());
    // `provider/model` without the provider.
    let short = |model: &str| match model.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => "—".to_owned(),
    };
    let write = short(&models.draft_model);
    let sort = match models.triage_profile.as_str() {
        "apple" => "Apple".to_owned(),
        _ => short(&models.triage_model),
    };
    let detail = if sort == write {
        fmt(
            lang,
            StringKey::SetFerrisSortsWrites,
            &[("who", writer), ("model", &write)],
        )
    } else {
        fmt(
            lang,
            StringKey::SetFerrisSortsAndWrites,
            &[("who", writer), ("sort", &sort), ("write", &write)],
        )
    };
    let down: Vec<&str> = s
        .ferris_health
        .iter()
        .filter(|health| health.state == AiHealthState::Unreachable)
        .flat_map(|health| &health.providers)
        .filter(|provider| !provider.ok)
        .map(|provider| provider.name.as_str())
        .collect();
    let (tone, title) = match s.ferris_block {
        Some(DraftBlock::NoKey) => (
            StatusTone::Down,
            t(lang, StringKey::SetFerrisNeedsKey).to_owned(),
        ),
        Some(_) => (
            StatusTone::Down,
            t(lang, StringKey::SetFerrisBlocked).to_owned(),
        ),
        None if !down.is_empty() => {
            let names = down.join(", ");
            (
                StatusTone::Down,
                fmt(lang, StringKey::SetFerrisDown, &[("names", &names)]),
            )
        }
        None if s.ferris_mode == FerrisMode::Local => (
            StatusTone::Ok,
            t(lang, StringKey::SetFerrisWorkingLocal).to_owned(),
        ),
        None => (
            StatusTone::Cloud,
            t(lang, StringKey::SetFerrisWorkingCloud).to_owned(),
        ),
    };
    (tone, title, detail)
}

/// Render Ferris page.
pub fn render(
    view: &SettingsView,
    p: &'static Palette,
    window: &mut Window,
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
    let (tone, title, detail) = status(view);
    let test_action = div()
        .id("ferris-test")
        .debug_selector(|| "ferris-test".into())
        .when(!s.ferris_testing, |el| {
            el.cursor_pointer().on_click(cx.listener(|view, _, _, cx| {
                view.state.ferris_testing = true;
                cx.emit(super::events::SettingsAction::Ai(AiAction::TestHealth));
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
    let action = (mode != FerrisMode::Off).then_some(test_action);
    page = page.child(status_line(p, tone, &title, Some(&detail), action));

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
                cx.emit(super::events::SettingsAction::Ai(AiAction::SwitchMode(m)));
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

    if let Some(problem) = view.models.local_problem {
        page = page.child(
            note_line(p, t(lang, problem), NoteTone::Danger)
                .debug_selector(|| "no-local-models".into()),
        );
    }
    page = page.children(server_row(view, p, cx));

    // OpenRouter key row: write-only, never echoes a saved key.
    if mode == FerrisMode::Cloud && view.task_models.draft_profile == "openrouter" {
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
                        .fs_sm()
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
            let mut waits = WAIT_DAYS.to_vec();
            if !waits.contains(&s.followup_days) {
                waits.insert(0, s.followup_days);
            }
            let label = |days: &u32| {
                ferripost_core::i18n::fmt(
                    lang,
                    StringKey::FollowupDays,
                    &[("n", &days.to_string())],
                )
                .into()
            };
            let choice = view.select(
                "followup-days",
                p,
                waits.iter().map(label).collect(),
                waits.iter().position(|days| *days == s.followup_days),
                cx,
                move |v, i, _| v.state.followup_days = waits[i],
            );
            page = page.child(sub_row(setting_row(
                p,
                lang,
                "followupDays",
                t(lang, StringKey::SetRemindAfter),
                None,
                false,
                s.focused_setting == "followupDays",
                Some(choice.into_any_element()),
                None,
            )));
        }
        if !(view.calendar_accounts.is_empty() && view.cal_account_cards.is_empty()) {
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
    }

    // ── Dictation ───────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetDictationHead),
        false,
    ));
    page = page.child(dictation_row(view, p, cx));

    // ── Expert: Providers ───────────────────────────────────────
    if expert {
        cx.defer_in(window, |view, _, cx| view.load_missing_models(cx));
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
        page = page.child(block_row(
            p,
            "providers",
            s.focused_setting == "providers",
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(lock_badge)
                .child(super::providers::render_providers_card(view, p, cx))
                .into_any_element(),
        ));

        // ── Expert: per-task models ─────────────────────────────
        if view.ferris_on() {
            page = page.child(section_header(
                p,
                lang,
                t(lang, StringKey::SetModelsHead),
                true,
            ));
            for task in [ModelTask::Sort, ModelTask::Write, ModelTask::Decide] {
                page = page.child(task_model_row(view, task, p, cx));
            }
        }

        // ── Expert: dictation model ─────────────────────────────
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::SetModelDictationHead),
            true,
        ));
        page = page.child(task_model_row(view, ModelTask::Dictate, p, cx));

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
        page = page.child(block_row(
            p,
            "searchModel",
            s.focused_setting == "searchModel",
            search_model_block(view, p, lang, cx),
        ));
    }

    page.into_any_element()
}

/// The search model: whether it is there, how far the index is, and the
/// button that fetches it.
fn search_model_block(
    view: &SettingsView,
    p: &'static Palette,
    lang: Language,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let local_only = view.state.local_only;
    let model = view.search_model;
    let line = match model.state {
        ModelState::Ready => fmt(
            lang,
            StringKey::EmbedReady,
            &[
                ("n", &model.indexed.to_string()),
                ("total", &model.eligible.to_string()),
            ],
        ),
        ModelState::Broken => format!("✗ {}", t(lang, StringKey::EmbedBroken)),
        ModelState::DownloadFailed => format!("✗ {}", t(lang, StringKey::EmbedFailed)),
        _ if local_only => t(lang, StringKey::EmbedMissingLocal).to_owned(),
        _ => t(lang, StringKey::EmbedMissing).to_owned(),
    };
    let loading = model.state == ModelState::Downloading;
    let missing = !matches!(model.state, ModelState::Ready | ModelState::Broken);
    let label = t(
        lang,
        if loading {
            StringKey::EmbedDownloading
        } else {
            StringKey::EmbedDownload
        },
    );
    let filled = local_only && !loading;
    let button = div()
        .id("download-search-model")
        .debug_selector(|| "download-search-model".into())
        .flex_none()
        .py(px(6.))
        .fs_md()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.accent))
        .when(filled, |el| {
            el.px(px(14.))
                .rounded(crate::ui_kit::Look::new(view.state.theme, p).control())
                .bg(rgb(p.accent))
                .text_color(rgb(p.on_accent))
        })
        .when(loading, |el| el.opacity(0.6))
        .when(!loading, |el| {
            el.cursor_pointer().on_click(cx.listener(|_, _, _, cx| {
                cx.emit(SettingsAction::Ai(AiAction::DownloadSearchModel));
            }))
        })
        .child(label);
    let heading = |key, color| {
        div()
            .flex_none()
            .fs_base()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(color))
            .child(t(lang, key))
    };
    div()
        .flex()
        .flex_col()
        .child(heading(StringKey::OnDemandHead, p.accent))
        .child(
            div()
                .mt(px(6.))
                .line_height(relative(1.5))
                .text_color(rgb(p.text2))
                .child(t(
                    lang,
                    if local_only {
                        StringKey::OnDemandNoteLocal
                    } else {
                        StringKey::OnDemandNote
                    },
                )),
        )
        .child(
            div()
                .mt(px(10.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .child(heading(StringKey::EmbedHead, p.text2))
                .child(div().fs_xs().text_color(rgb(p.text2)).child(line))
                .when(missing, |el| el.child(button)),
        )
        .into_any_element()
}
