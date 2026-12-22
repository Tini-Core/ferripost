//! Writing style settings rows for Settings › Accounts

use ferripost_core::Language;
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, Div, div, prelude::*, px};

use super::SettingsView;
use super::events::{SettingsAction, StyleAction};
use super::rows::{NoteTone, example, link_text, note_line, setting_row, stack, switch_track};
use crate::text_edit::TextField;
use crate::theme::Palette;

/// When the style was learned, in calendar days.
fn freshness(lang: Language, at: i64) -> String {
    let day = |ms| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|time| time.with_timezone(&chrono::Local).date_naive())
    };
    let days = day(at)
        .map(|day| (chrono::Local::now().date_naive() - day).num_days())
        .unwrap_or(0);
    match days {
        ..=0 => t(lang, StringKey::UpdatedToday).to_owned(),
        1 => t(lang, StringKey::UpdatedYesterday).to_owned(),
        n => i18n::fmt(lang, StringKey::UpdatedDaysAgo, &[("n", &n.to_string())]),
    }
}

pub fn render_writing_style_rows(
    view: &SettingsView,
    account_id: u64,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Vec<Div> {
    let s = &view.state;
    let lang = s.language;
    let style = view
        .writing_styles
        .get(&account_id)
        .cloned()
        .unwrap_or_default();

    let mut learn_desc = match style.learned {
        Some((replies, at)) => i18n::fmt(
            lang,
            StringKey::SetStyleLearned,
            &[("n", &replies.to_string()), ("when", &freshness(lang, at))],
        ),
        None => t(lang, StringKey::NoProfileYet).to_owned(),
    };
    if !style.traits.is_empty() {
        let traits: Vec<&str> = style.traits.iter().take(4).map(String::as_str).collect();
        learn_desc = format!("{learn_desc} · {}", traits.join(", "));
    }

    let mut rows = Vec::new();

    // 1. Learn writing style switch
    let learn_on = style.learn_enabled;
    rows.push(setting_row(
        p,
        lang,
        "style",
        t(lang, StringKey::SetLearnStyle),
        Some(&learn_desc),
        false,
        s.focused_setting == "style",
        Some(
            switch_track(p, learn_on, false)
                .id(("style-learn", account_id))
                .cursor_pointer()
                .debug_selector(move || format!("style-learn-{account_id}"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    let next = !learn_on;
                    v.writing_styles
                        .entry(account_id)
                        .or_default()
                        .learn_enabled = next;
                    cx.emit(SettingsAction::Style(StyleAction::SetLearn {
                        account_id: account_id as i64,
                        enabled: next,
                    }));
                    cx.notify();
                }))
                .into_any_element(),
        ),
        None,
    ));

    // 2. The user's own rules
    let hint = if view.rules_saved == Some(account_id) {
        StringKey::VoiceRulesSaved
    } else {
        StringKey::SetStyleRulesDesc
    };
    let rules = TextField::bound(
        &view.field(format!("style-rules-{account_id}"), cx),
        &style.instructions,
        p,
        cx,
        move |v, text, cx| v.type_style_rules(account_id, text, cx),
    )
    .placeholder(t(lang, StringKey::VoiceRulesPh))
    .placeholder_color(p.text2)
    .multiline()
    .filled();
    rows.push(setting_row(
        p,
        lang,
        "styleRules",
        t(lang, StringKey::VoiceRulesLabel),
        Some(t(lang, hint)),
        false,
        s.focused_setting == "styleRules",
        None,
        Some(
            stack()
                .debug_selector(move || format!("style-rules-{account_id}"))
                .child(rules)
                .into_any_element(),
        ),
    ));

    // 3. Expert row: Sample reply + Relearn now
    if s.expert {
        let relearning = style.relearning;
        let previewing = style.previewing;
        let failure = style
            .failure
            .as_deref()
            .map(|text| note_line(p, text, NoteTone::Danger));
        let sample = style.preview_reply.as_deref().map(|text| example(p, text));
        let below = (failure.is_some() || sample.is_some()).then(|| {
            div()
                .mt(px(-10.))
                .children(failure)
                .children(sample)
                .into_any_element()
        });
        rows.push(setting_row(
            p,
            lang,
            "styleRelearn",
            t(lang, StringKey::SetStyleRelearn),
            Some(t(lang, StringKey::SetStyleRelearnDesc)),
            true,
            s.focused_setting == "styleRelearn",
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id(("style-preview", account_id))
                            .debug_selector(move || format!("style-preview-{account_id}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if previewing {
                                    return;
                                }
                                let style = v.writing_styles.entry(account_id).or_default();
                                style.previewing = true;
                                style.preview_reply = None;
                                style.failure = None;
                                cx.emit(SettingsAction::Style(StyleAction::Preview {
                                    account_id: account_id as i64,
                                }));
                                cx.notify();
                            }))
                            .child(link_text(
                                p,
                                t(
                                    lang,
                                    if previewing {
                                        StringKey::PreviewRunning
                                    } else {
                                        StringKey::SetSampleReply
                                    },
                                ),
                                false,
                                previewing,
                            )),
                    )
                    .child(
                        div()
                            .id(("style-relearn", account_id))
                            .debug_selector(move || format!("style-relearn-{account_id}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if !relearning {
                                    v.writing_styles.entry(account_id).or_default().relearning =
                                        true;
                                    cx.emit(SettingsAction::Style(StyleAction::Relearn {
                                        account_id: account_id as i64,
                                    }));
                                    cx.notify();
                                }
                            }))
                            .child(link_text(
                                p,
                                t(
                                    lang,
                                    if relearning {
                                        StringKey::Reading
                                    } else {
                                        StringKey::SetRelearnNow
                                    },
                                ),
                                false,
                                relearning,
                            )),
                    )
                    .into_any_element(),
            ),
            below,
        ));
    }

    rows
}
