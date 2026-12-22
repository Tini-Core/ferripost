//! Settings › Mail and Settings › Calendar.

use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*, px, rgb};

use ferripost_core::i18n::{StringKey, t};

use crate::theme::Palette;

use super::FerrisMode;
use super::rows::{
    MIN_FONT, NoteTone, block_row, link_text, note_line, page_head, section_header, setting_row,
    switch_track,
};
use super::{SettingsState, SettingsView};

/// A toggle row: label left, switch right.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    s: &SettingsState,
    p: &'static Palette,
    id: &str,
    label: &str,
    desc: Option<&str>,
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
        false,
        s.focused_setting == id,
        Some(control),
        None,
    )
    .into_any_element()
}

/// Render the Mail page.
pub fn render_mail(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let ferris_on = s.ferris_mode != FerrisMode::Off;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetMail),
        t(lang, StringKey::SetMailSub),
    ));

    // ── Inbox ───────────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetInboxHead),
        false,
    ));
    page = page.child(toggle_row(
        s,
        p,
        "showFolders",
        t(lang, StringKey::ShowFoldersLabel),
        Some(t(lang, StringKey::SetShowFoldersDesc)),
        s.show_folders,
        |view| view.state.show_folders = !view.state.show_folders,
        cx,
    ));
    if ferris_on {
        page = page.child(toggle_row(
            s,
            p,
            "autoJunk",
            t(lang, StringKey::SetAutoJunk),
            Some(t(lang, StringKey::SetAutoJunkDesc)),
            s.auto_junk,
            |view| view.state.auto_junk = !view.state.auto_junk,
            cx,
        ));
    }
    page = page.child(note_line(
        p,
        t(lang, StringKey::JunkAlwaysNote),
        NoteTone::Plain,
    ));

    // ── Rules (only when Ferris is on) ─────────────────────────
    if ferris_on {
        page = page.child(section_header(
            p,
            lang,
            t(lang, StringKey::RulesHead),
            false,
        ));
        page = page.child(note_line(
            p,
            t(lang, StringKey::SetRulesDesc),
            NoteTone::Plain,
        ));
        page = page.child(
            block_row(
                p,
                "rules",
                s.focused_setting == "rules",
                super::rules::render_rules_section(view, p, cx).into_any_element(),
            )
            .into_any_element(),
        );
    }

    let _ = link_text;
    let _ = MIN_FONT;
    let _ = px;
    let _ = rgb;
    page.into_any_element()
}

/// Render the Calendar page.
pub fn render_calendar(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let s = &view.state;
    let lang = s.language;
    let mut page = div().flex().flex_col().w_full().child(page_head(
        p,
        t(lang, StringKey::SetCalendar),
        t(lang, StringKey::SetCalendarSub),
    ));

    // ── Calendar accounts & CardDAV address books ───────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::SetCalendarsHead),
        false,
    ));
    page = page.child(
        block_row(
            p,
            "calendars",
            s.focused_setting == "calendars",
            view.calendar_accounts_section(p, cx).into_any_element(),
        )
        .into_any_element(),
    );

    // ── Tasks sync ──────────────────────────────────────────────
    page = page.child(
        setting_row(
            p,
            lang,
            "tasksSync",
            t(lang, StringKey::TaskSyncHead),
            None,
            false,
            s.focused_setting == "tasksSync",
            Some(super::invitations::render_tasks_sync_control(view, p, cx).into_any_element()),
            None,
        )
        .into_any_element(),
    );

    // ── Invitations ─────────────────────────────────────────────
    page = page.child(section_header(
        p,
        lang,
        t(lang, StringKey::IvSetHead),
        false,
    ));
    page = page.child(
        block_row(
            p,
            "invitations",
            s.focused_setting == "invitations",
            super::invitations::render_invitations_section(view, p, cx).into_any_element(),
        )
        .into_any_element(),
    );

    page.into_any_element()
}
