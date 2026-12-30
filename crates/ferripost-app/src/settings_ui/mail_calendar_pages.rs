//! Settings › Mail and Settings › Calendar.

use gpui::{Context, Div, prelude::*};

use ferripost_core::i18n::{StringKey, t};

use crate::theme::Palette;

use super::SettingsView;
use super::invitations::{render_invitations_section, tasks_sync_choice};
use super::page::{Group, block, page, section, setting, toggle};
use super::rows::{NoteTone, note_line};
use super::rules::render_rules_section;

/// Render the Mail page.
pub fn render_mail(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    page(&view.state, StringKey::SetMail, StringKey::SetMailSub)
        .children(inbox(view, p, cx))
        .children(super::templates::templates(view, p, cx))
        .when(view.ferris_on(), |el| el.children(rules(view, p, cx)))
}

fn inbox(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    section(s, StringKey::SetInboxHead)
        .child(toggle(
            s,
            "showFolders",
            (StringKey::ShowFoldersLabel, StringKey::SetShowFoldersDesc),
            s.show_folders,
            |s| &mut s.show_folders,
            cx,
        ))
        .when(view.ferris_on(), |el| {
            el.child(toggle(
                s,
                "autoJunk",
                (StringKey::SetAutoJunk, StringKey::SetAutoJunkDesc),
                s.auto_junk,
                |s| &mut s.auto_junk,
                cx,
            ))
        })
        .child(note_line(
            p,
            t(s.language, StringKey::JunkAlwaysNote),
            NoteTone::Plain,
        ))
}

fn rules(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    section(s, StringKey::RulesHead)
        .child(note_line(
            p,
            t(s.language, StringKey::SetRulesDesc),
            NoteTone::Plain,
        ))
        .child(block(s, "rules", render_rules_section(view, p, cx)))
}

/// Render the Calendar page.
pub fn render_calendar(
    view: &SettingsView,
    p: &'static Palette,
    cx: &mut Context<SettingsView>,
) -> Div {
    let s = &view.state;
    page(s, StringKey::SetCalendar, StringKey::SetCalendarSub)
        .children(calendars(view, p, cx))
        .children(section(s, StringKey::IvSetHead).child(block(
            s,
            "invitations",
            render_invitations_section(view, p, cx),
        )))
}

fn calendars(view: &SettingsView, p: &'static Palette, cx: &mut Context<SettingsView>) -> Group {
    let s = &view.state;
    let lang = s.language;
    // Without a calendar that keeps tasks there is nothing to choose.
    let keeps_tasks = !view.vtodo_calendars.is_empty() || view.tasks_sync_calendar.is_some();
    section(s, StringKey::SetCalendarsHead)
        .child(block(s, "calendars", view.calendar_accounts_section(p, cx)))
        .when(keeps_tasks, |el| {
            el.child(
                setting(s, "tasksSync", t(lang, StringKey::TaskSyncHead))
                    .desc(t(lang, StringKey::TaskSyncNote))
                    .control(tasks_sync_choice(view, p, cx)),
            )
        })
}
