//! Writing style settings rows for Settings › Accounts

use ferripost_core::Language;
use ferripost_core::i18n::{self, StringKey, t};
use gpui::{Context, div, prelude::*, px};

use super::SettingsView;
use super::events::{SettingsAction, StyleAction, WritingStyleView};
use super::page::{SettingRow, setting};
use super::rows::{NoteTone, example, link_text, note_line, stack, switch_track};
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

/// The rows of an account's writing style.
pub fn render_writing_style_rows(
    view: &SettingsView,
    account_id: u64,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Vec<SettingRow> {
    let style = view
        .writing_styles
        .get(&account_id)
        .cloned()
        .unwrap_or_default();
    let mut rows = vec![
        learn_row(view, account_id, &style, p, cx),
        rules_row(view, account_id, &style, p, cx),
    ];
    if view.state.expert {
        rows.push(relearn_row(view, account_id, &style, p, cx));
    }
    rows
}

/// Whether the style is learned, and what was found so far.
fn learn_row(
    view: &SettingsView,
    account_id: u64,
    style: &WritingStyleView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
    let mut desc = match style.learned {
        Some((replies, at)) => i18n::fmt(
            lang,
            StringKey::SetStyleLearned,
            &[("n", &replies.to_string()), ("when", &freshness(lang, at))],
        ),
        None => t(lang, StringKey::NoProfileYet).to_owned(),
    };
    if !style.traits.is_empty() {
        let traits: Vec<&str> = style.traits.iter().take(4).map(String::as_str).collect();
        desc = format!("{desc} · {}", traits.join(", "));
    }
    let learn_on = style.learn_enabled;
    let switch = switch_track(p, learn_on, false)
        .id(("style-learn", account_id))
        .cursor_pointer()
        .debug_selector(move || format!("style-learn-{account_id}"))
        .on_click(cx.listener(move |v, _, _, cx| {
            let enabled = !learn_on;
            v.writing_styles
                .entry(account_id)
                .or_default()
                .learn_enabled = enabled;
            cx.emit(SettingsAction::Style(StyleAction::SetLearn {
                account_id: account_id as i64,
                enabled,
            }));
            cx.notify();
        }));
    setting(s, "style", t(lang, StringKey::SetLearnStyle))
        .desc(desc)
        .control(switch)
}

/// The user's own rules.
fn rules_row(
    view: &SettingsView,
    account_id: u64,
    style: &WritingStyleView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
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
    setting(s, "styleRules", t(lang, StringKey::VoiceRulesLabel))
        .desc(t(lang, hint))
        .below(
            stack()
                .debug_selector(move || format!("style-rules-{account_id}"))
                .child(rules),
        )
}

/// Learning again right now, and a sample reply in the current style.
fn relearn_row(
    view: &SettingsView,
    account_id: u64,
    style: &WritingStyleView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> SettingRow {
    let s = &view.state;
    let lang = s.language;
    let (relearning, previewing) = (style.relearning, style.previewing);
    let busy_text = |busy, running, idle| {
        let label = t(lang, if busy { running } else { idle });
        link_text(p, label, false, busy)
    };
    let preview = div()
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
        .child(busy_text(
            previewing,
            StringKey::PreviewRunning,
            StringKey::SetSampleReply,
        ));
    let relearn = div()
        .id(("style-relearn", account_id))
        .debug_selector(move || format!("style-relearn-{account_id}"))
        .cursor_pointer()
        .on_click(cx.listener(move |v, _, _, cx| {
            if relearning {
                return;
            }
            v.writing_styles.entry(account_id).or_default().relearning = true;
            cx.emit(SettingsAction::Style(StyleAction::Relearn {
                account_id: account_id as i64,
            }));
            cx.notify();
        }))
        .child(busy_text(
            relearning,
            StringKey::Reading,
            StringKey::SetRelearnNow,
        ));
    let failure = style
        .failure
        .as_deref()
        .map(|text| note_line(p, text, NoteTone::Danger));
    let sample = style.preview_reply.as_deref().map(|text| example(p, text));
    let below = (failure.is_some() || sample.is_some())
        .then(|| div().mt(px(-10.)).children(failure).children(sample));
    setting(s, "styleRelearn", t(lang, StringKey::SetStyleRelearn))
        .desc(t(lang, StringKey::SetStyleRelearnDesc))
        .expert()
        .control(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(preview)
                .child(relearn),
        )
        .when_some(below, SettingRow::below)
}
