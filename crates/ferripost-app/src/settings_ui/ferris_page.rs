//! Settings › Ferris: on/off and where it thinks, what it does, dictation, and
//! the expert sections (providers, per-task models, fine-tuning).
//!
//! The OpenRouter key field is write-only: it stores into [`zeroize::Zeroizing`]
//! and never echoes a saved key.

use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
    relative, rgb,
};

use ferripost_ai::dictation::{APPLE, LOCAL};
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::chrome::ai_status::AiHealthState;
use crate::theme::Palette;
use crate::views::DraftBlock;

use super::events::{AiAction, ModelState, SettingsAction};
use super::page::{
    Group, SettingRow, block, choice, expert_section, page, section, setting, toggle,
};
use super::rows::{
    NoteTone, StatusTone, help, link_button, link_text, note_line, org_locked_badge, plain_button,
    status_line, sub_row,
};
use super::task_models::{ModelTask, task_model_row};
use super::text_field::Edit;
use super::{FerrisMode, SettingsView};

/// Where Ferris can think.
const MODES: [(FerrisMode, StringKey); 3] = [
    (FerrisMode::Off, StringKey::SetFerrisOff),
    (FerrisMode::Local, StringKey::SetFerrisLocal),
    (FerrisMode::Cloud, StringKey::SetFerrisCloud),
];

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
) -> Option<SettingRow> {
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
    let change = link_button(p, "server-change", t(lang, StringKey::SetChange))
        .debug_selector(|| "server-change".into())
        .on_click(cx.listener(|view, _, _, cx| {
            let entry = super::search::SETTINGS_INDEX
                .iter()
                .find(|entry| entry.id == "providers");
            if let Some(entry) = entry {
                view.open_entry(entry, cx);
            }
        }));
    Some(setting(s, "server", label).desc(desc).control(change))
}

/// Who writes down what is said: Apple or the speech model on this Mac, or a
/// provider.
fn dictation_row(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
    let current = match view.task_models.stt_profile.as_str() {
        "" => APPLE,
        id => id,
    };
    // Apple's recognition does not depend on Apple Intelligence.
    let mut ids = vec![APPLE.to_owned(), LOCAL.to_owned()];
    let mut names: Vec<SharedString> = vec![
        t(lang, StringKey::SetDictationApple).into(),
        t(lang, StringKey::SetDictationLocal).into(),
    ];
    for profile in &view.ai_profiles {
        if !s.local_only || profile.on_device() || profile.id == current {
            ids.push(profile.id.clone());
            names.push(profile.name.clone().into());
        }
    }
    let desc = if current == LOCAL {
        StringKey::SetDictationLocalDesc
    } else if current == APPLE {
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
    setting(s, "dictation", t(lang, StringKey::SetDictation))
        .desc(t(lang, desc))
        .control(choice)
        .when(current == LOCAL, |row| {
            row.below(speech_model_line(view, p, cx))
        })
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

/// Render the Ferris page.
pub fn render(
    view: &SettingsView,
    p: &'static Palette,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Div {
    let s = &view.state;
    page(s, StringKey::SetFerris, StringKey::SetFerrisSub)
        .child(banner(view, p, cx))
        .children(place(view, p, cx))
        .when(view.ferris_on(), |el| el.children(duties(view, p, cx)))
        .children(section(s, StringKey::SetDictationHead).child(dictation_row(view, p, cx)))
        .when(s.expert, |el| {
            cx.defer_in(window, |view, _, cx| view.load_missing_models(cx));
            el.children(providers(view, p, cx))
                .when(view.ferris_on(), |el| el.children(models(view, p, cx)))
                .children(
                    expert_section(s, StringKey::SetModelDictationHead).child(task_model_row(
                        view,
                        ModelTask::Dictate,
                        p,
                        cx,
                    )),
                )
                .children(fine_tuning(view, p, cx))
        })
}

/// Whether Ferris works, and a button that tries it.
fn banner(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Div {
    let testing = view.state.ferris_testing;
    let label = if testing {
        StringKey::SetChecking
    } else {
        StringKey::SetTest
    };
    let test = view.ferris_on().then(|| {
        div()
            .id("ferris-test")
            .debug_selector(|| "ferris-test".into())
            .when(!testing, |el| {
                el.cursor_pointer().on_click(cx.listener(|view, _, _, cx| {
                    view.state.ferris_testing = true;
                    cx.emit(SettingsAction::Ai(AiAction::TestHealth));
                    cx.notify();
                }))
            })
            .child(link_text(p, t(view.state.language, label), false, testing))
            .into_any_element()
    });
    let (tone, title, detail) = status(view);
    status_line(p, tone, &title, Some(&detail), test)
}

/// Where Ferris runs, and what it needs there.
fn place(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    let lang = s.language;
    let desc = match s.ferris_mode {
        FerrisMode::Off => StringKey::SetFerrisWhereOff,
        FerrisMode::Local => StringKey::SetFerrisWhereLocal,
        FerrisMode::Cloud => StringKey::SetFerrisWhereCloud,
    };
    let cloud = s.ferris_mode == FerrisMode::Cloud;
    let modes = choice(
        s,
        "ferrisMode",
        &MODES,
        s.ferris_mode,
        |view, mode, cx| {
            view.state.ferris_mode = mode;
            cx.emit(SettingsAction::Ai(AiAction::SwitchMode(mode)));
        },
        cx,
    );
    section(s, StringKey::SetFerrisWhereHead)
        .child(
            setting(s, "ferrisMode", t(lang, StringKey::SetFerrisWhere))
                .desc(t(lang, desc))
                .control(modes),
        )
        .when(cloud && s.local_only, |el| {
            el.child(note_line(
                p,
                t(lang, StringKey::SetCloudLocalOnly),
                NoteTone::Danger,
            ))
        })
        .children(view.models.local_problem.map(|problem| {
            note_line(p, t(lang, problem), NoteTone::Danger)
                .debug_selector(|| "no-local-models".into())
        }))
        .children(server_row(view, p, cx))
        .when(
            cloud && view.task_models.draft_profile == "openrouter",
            |el| el.child(openrouter_key_row(view, p, cx)),
        )
}

fn openrouter_key_row(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
    let row = setting(s, "openrouterKey", t(lang, StringKey::SetOrKey)).desc(t(
        lang,
        if s.openrouter_has_key {
            StringKey::SetOrKeySaved
        } else {
            StringKey::SetOrKeyDesc
        },
    ));
    if s.openrouter_has_key && !s.openrouter_editing {
        return row.control(
            link_button(p, "or-replace", t(lang, StringKey::SetReplace)).on_click(cx.listener(
                |view, _, _, cx| {
                    view.state.openrouter_editing = true;
                    cx.notify();
                },
            )),
        );
    }
    row.control(openrouter_key_field(view, p, cx))
}

/// The write-only key field: masked bullets, Zeroizing buffer. Clicking
/// focuses it; keystrokes go to `api_key.apply_key`.
fn openrouter_key_field(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> impl IntoElement + use<> {
    let s = &view.state;
    let value = div()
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
        .child(view.api_key.display());
    div()
        .id("or-key-field")
        .debug_selector(|| "or-key-field".into())
        .track_focus(&view.api_key_focus)
        .cursor(gpui::CursorStyle::IBeam)
        .on_click(cx.listener(|view, _, window, cx| view.focus_api_key(window, cx)))
        .on_key_down(cx.listener(|view, event, _, cx| type_api_key(view, event, cx)))
        .flex()
        .items_center()
        .gap_2()
        .child(value)
        .child(
            link_button(p, "or-key-save", t(s.language, StringKey::Save))
                .on_click(cx.listener(|view, _, _, cx| save_api_key(view, cx))),
        )
}

fn type_api_key(
    view: &mut SettingsView,
    event: &gpui::KeyDownEvent,
    cx: &mut Context<SettingsView>,
) {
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
        // Esc is handled by the SettingsEsc action (bindings dispatch before
        // key-down listeners).
        Edit::Cancelled | Edit::Ignored => {}
    }
}

/// What Ferris does without being asked.
fn duties(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    let has_calendar = !(view.calendar_accounts.is_empty() && view.cal_account_cards.is_empty());
    section(s, StringKey::SetFerrisDoesHead)
        .child(note_line(
            p,
            t(s.language, StringKey::SetFerrisAlwaysOn),
            NoteTone::Plain,
        ))
        .child(toggle(
            s,
            "tasksAuto",
            (StringKey::SetTasksAuto, StringKey::SetTasksAutoDesc),
            s.tasks_auto,
            |s| &mut s.tasks_auto,
            cx,
        ))
        .child(toggle(
            s,
            "followups",
            (StringKey::SetFollowups, StringKey::SetFollowupsDesc),
            s.followups,
            |s| &mut s.followups,
            cx,
        ))
        .when(s.followups, |el| {
            el.child(sub_row(followup_days(view, p, cx)))
        })
        .when(has_calendar, |el| {
            el.child(toggle(
                s,
                "draftCalendar",
                (StringKey::SetDraftCalendar, StringKey::SetDraftCalendarDesc),
                s.draft_calendar,
                |s| &mut s.draft_calendar,
                cx,
            ))
        })
}

/// After how many days without an answer Ferris reminds.
fn followup_days(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
    let mut waits = WAIT_DAYS.to_vec();
    if !waits.contains(&s.followup_days) {
        waits.insert(0, s.followup_days);
    }
    let label = |days: &u32| fmt(lang, StringKey::FollowupDays, &[("n", &days.to_string())]).into();
    let choice = view.select(
        "followup-days",
        p,
        waits.iter().map(label).collect(),
        waits.iter().position(|days| *days == s.followup_days),
        cx,
        move |v, i, _| v.state.followup_days = waits[i],
    );
    setting(s, "followupDays", t(lang, StringKey::SetRemindAfter)).control(choice)
}

fn providers(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    // Org-managed profiles lock their URL/style/name.
    let managed = !ferripost_core::ORG_CONFIG.ai_profiles.is_empty();
    let cards = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .when(managed, |el| el.child(org_locked_badge(p, s.language)))
        .child(super::providers::render_providers_card(view, p, cx));
    expert_section(s, StringKey::SetProvidersHead).child(block(s, "providers", cards))
}

fn models(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let tasks = [ModelTask::Sort, ModelTask::Write, ModelTask::Decide];
    expert_section(&view.state, StringKey::SetModelsHead)
        .children(tasks.map(|task| task_model_row(view, task, p, cx)))
}

fn fine_tuning(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    expert_section(s, StringKey::SetFineTuningHead)
        .child(
            toggle(
                s,
                "zdr",
                (StringKey::SetZdr, StringKey::SetZdrDesc),
                s.zdr_only,
                |s| &mut s.zdr_only,
                cx,
            )
            .expert(),
        )
        .child(
            toggle(
                s,
                "localThinking",
                (StringKey::SetLocalThinking, StringKey::SetLocalThinkingDesc),
                s.local_thinking,
                |s| &mut s.local_thinking,
                cx,
            )
            .expert(),
        )
        .child(block(s, "searchModel", search_model_block(view, p, cx)))
}

/// The search model: whether it is there, how far the index is, and the
/// button that fetches it.
fn search_model_block(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let lang = view.state.language;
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
}
