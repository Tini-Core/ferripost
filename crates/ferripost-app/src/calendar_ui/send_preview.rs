//! Pure send-preview classifier and `SendPreviewLine` renderer for `EventEditor`

use crate::type_scale::TypeScale as _;
use std::collections::HashSet;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, div, rgb};

use crate::calendar_ui::event_editor::EventEditor;
use crate::calendar_ui::types::{CalendarAttendee, EventForm};
use crate::reader::ReaderEnv;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DetailField {
    Title,
    Location,
    Notes,
    VideoCall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendPreview {
    None,
    Invite {
        count: usize,
    },
    Reschedule {
        kept: usize,
        added: usize,
        removed: usize,
    },
    Details {
        kept: usize,
        added: usize,
        removed: usize,
        fields: Vec<DetailField>,
    },
    Ask {
        kept: usize,
        added: usize,
        removed: usize,
        fields: Vec<DetailField>,
    },
    GuestsOnly {
        added: usize,
        removed: usize,
    },
    Server {
        count: usize,
        host: Option<String>,
    },
    Silent,
    Unchanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveAction {
    Save,
    SaveAndSend,
    SaveAndUpdate,
    SaveSilent,
}

#[derive(Debug, Clone)]
pub struct FormDiff {
    pub schedule_changed: bool,
    pub detail_fields: Vec<DetailField>,
    pub added: usize,
    pub removed: usize,
    pub kept: usize,
    pub total_guests: usize,
    pub unsaved: bool,
}

/// Guests excluding the organizer's own addresses.
pub fn guests_besides_organizer<'a>(
    attendees: &'a [CalendarAttendee],
    my_addresses: &[String],
) -> Vec<&'a CalendarAttendee> {
    let mine: HashSet<String> = my_addresses
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    attendees
        .iter()
        .filter(|a| !mine.contains(&a.email.trim().to_ascii_lowercase()))
        .collect()
}

pub fn compute_form_diff(
    baseline_form: &EventForm,
    current_form: &EventForm,
    baseline_attendees: &[CalendarAttendee],
    current_attendees: &[CalendarAttendee],
    my_addresses: &[String],
) -> FormDiff {
    let schedule_changed = baseline_form.all_day != current_form.all_day
        || baseline_form.start_date != current_form.start_date
        || baseline_form.end_date != current_form.end_date
        || baseline_form.start_time != current_form.start_time
        || baseline_form.end_time != current_form.end_time
        || baseline_form.tzid != current_form.tzid
        || baseline_form.rec != current_form.rec
        || baseline_form.rec_custom != current_form.rec_custom;

    let mut detail_fields = Vec::new();
    if baseline_form.summary.trim() != current_form.summary.trim() {
        detail_fields.push(DetailField::Title);
    }
    if baseline_form.location.trim() != current_form.location.trim() {
        detail_fields.push(DetailField::Location);
    }
    if baseline_form.description.trim() != current_form.description.trim() {
        detail_fields.push(DetailField::Notes);
    }
    if baseline_form.conference.trim() != current_form.conference.trim() {
        detail_fields.push(DetailField::VideoCall);
    }

    let prev_emails: HashSet<String> = guests_besides_organizer(baseline_attendees, my_addresses)
        .into_iter()
        .map(|a| a.email.trim().to_ascii_lowercase())
        .collect();
    let cur_emails: HashSet<String> = guests_besides_organizer(current_attendees, my_addresses)
        .into_iter()
        .map(|a| a.email.trim().to_ascii_lowercase())
        .collect();

    let added = cur_emails.difference(&prev_emails).count();
    let removed = prev_emails.difference(&cur_emails).count();
    let kept = cur_emails.intersection(&prev_emails).count();
    let roles_changed = baseline_attendees.len() != current_attendees.len()
        || baseline_attendees.iter().any(|b| {
            current_attendees
                .iter()
                .find(|c| c.email.eq_ignore_ascii_case(&b.email))
                .is_none_or(|c| c.role != b.role)
        });
    let meta_changed = baseline_form.alarm != current_form.alarm
        || baseline_form.transparency != current_form.transparency;

    let unsaved = schedule_changed
        || !detail_fields.is_empty()
        || added > 0
        || removed > 0
        || roles_changed
        || meta_changed;

    FormDiff {
        schedule_changed,
        detail_fields,
        added,
        removed,
        kept,
        total_guests: cur_emails.len(),
        unsaved,
    }
}

pub fn classify_send_preview(
    existing: bool,
    organizer_is_me: bool,
    server_sends: bool,
    server_host: Option<&str>,
    guest_updates_mode: &str,
    silent: bool,
    diff: &FormDiff,
) -> SendPreview {
    if !organizer_is_me {
        return SendPreview::None;
    }
    if diff.total_guests == 0 && diff.removed == 0 {
        return SendPreview::None;
    }
    if server_sends {
        return SendPreview::Server {
            count: diff.total_guests.max(diff.removed),
            host: server_host.map(str::to_owned),
        };
    }
    if silent {
        return SendPreview::Silent;
    }
    if !existing {
        return SendPreview::Invite {
            count: diff.total_guests,
        };
    }
    if diff.schedule_changed {
        return SendPreview::Reschedule {
            kept: diff.kept,
            added: diff.added,
            removed: diff.removed,
        };
    }
    if !diff.detail_fields.is_empty() {
        if diff.kept > 0 && guest_updates_mode == "ask" {
            return SendPreview::Ask {
                kept: diff.kept,
                added: diff.added,
                removed: diff.removed,
                fields: diff.detail_fields.clone(),
            };
        }
        return SendPreview::Details {
            kept: diff.kept,
            added: diff.added,
            removed: diff.removed,
            fields: diff.detail_fields.clone(),
        };
    }
    if diff.added > 0 || diff.removed > 0 {
        return SendPreview::GuestsOnly {
            added: diff.added,
            removed: diff.removed,
        };
    }
    SendPreview::Unchanged
}

pub fn will_send(preview: &SendPreview) -> bool {
    matches!(
        preview,
        SendPreview::Invite { .. }
            | SendPreview::Reschedule { .. }
            | SendPreview::Details { .. }
            | SendPreview::GuestsOnly { .. }
    )
}

pub fn save_action(preview: &SendPreview, existing: bool) -> SaveAction {
    match preview {
        SendPreview::Silent => SaveAction::SaveSilent,
        SendPreview::Invite { .. } => SaveAction::SaveAndSend,
        SendPreview::Reschedule { .. }
        | SendPreview::Details { .. }
        | SendPreview::GuestsOnly { .. } => {
            if existing {
                SaveAction::SaveAndUpdate
            } else {
                SaveAction::SaveAndSend
            }
        }
        SendPreview::None
        | SendPreview::Ask { .. }
        | SendPreview::Server { .. }
        | SendPreview::Unchanged => SaveAction::Save,
    }
}

pub fn save_button_label(env: &ReaderEnv, action: SaveAction) -> &'static str {
    match action {
        SaveAction::Save => env.t(StringKey::CvSave),
        SaveAction::SaveAndSend => env.t(StringKey::IvSaveSend),
        SaveAction::SaveAndUpdate => env.t(StringKey::IvSaveSendUpdate),
        SaveAction::SaveSilent => env.t(StringKey::IvSaveSilent),
    }
}

pub fn guest_words(env: &ReaderEnv, count: usize) -> String {
    if count == 1 {
        "1".to_owned()
    } else {
        env.fmt(StringKey::IvGuestsN, &[("n", &count.to_string())])
    }
}

pub fn field_words(env: &ReaderEnv, fields: &[DetailField], definite: bool) -> String {
    let names: Vec<&str> = fields
        .iter()
        .map(|f| match (f, definite) {
            (DetailField::Title, false) => env.t(StringKey::IvFieldTitle),
            (DetailField::Location, false) => env.t(StringKey::IvFieldPlace),
            (DetailField::Notes, false) => env.t(StringKey::IvFieldNotes),
            (DetailField::VideoCall, false) => env.t(StringKey::IvFieldLink),
            (DetailField::Title, true) => env.t(StringKey::IvFieldTitleThe),
            (DetailField::Location, true) => env.t(StringKey::IvFieldPlaceThe),
            (DetailField::Notes, true) => env.t(StringKey::IvFieldNotesThe),
            (DetailField::VideoCall, true) => env.t(StringKey::IvFieldLinkThe),
        })
        .collect();
    names.join(", ")
}

pub fn preview_text(
    env: &ReaderEnv,
    preview: &SendPreview,
    existing: bool,
    own_address: Option<&str>,
) -> Option<String> {
    match preview {
        SendPreview::None => None,
        SendPreview::Invite { count } => {
            let who = guest_words(env, *count);
            let addr = own_address.unwrap_or("…");
            Some(env.fmt(StringKey::IvPrevInvite, &[("who", &who), ("addr", addr)]))
        }
        SendPreview::Reschedule {
            kept,
            added,
            removed,
        } => {
            let who = guest_words(env, kept + added);
            let mut base = env.fmt(StringKey::IvPrevReschedule, &[("who", &who)]);
            if *removed > 0 {
                let rem = guest_words(env, *removed);
                base.push_str(&format!(
                    " {}",
                    env.fmt(StringKey::IvPrevRemoved, &[("who", &rem)])
                ));
            }
            Some(base)
        }
        SendPreview::Details {
            kept,
            added,
            removed,
            fields,
        } => {
            let who = guest_words(env, kept + added);
            let f = field_words(env, fields, false);
            let mut base = env.fmt(StringKey::IvPrevDetails, &[("who", &who), ("fields", &f)]);
            if *removed > 0 {
                let rem = guest_words(env, *removed);
                base.push_str(&format!(
                    " {}",
                    env.fmt(StringKey::IvPrevRemoved, &[("who", &rem)])
                ));
            }
            Some(base)
        }
        SendPreview::Ask { kept, .. } => {
            let who = guest_words(env, *kept);
            Some(env.fmt(StringKey::IvPrevAsk, &[("who", &who)]))
        }
        SendPreview::GuestsOnly { added, removed } => {
            if *added > 0 && *removed > 0 {
                let a = guest_words(env, *added);
                let r = guest_words(env, *removed);
                Some(env.fmt(
                    StringKey::IvPrevAddedRemoved,
                    &[("added", &a), ("removed", &r)],
                ))
            } else if *added > 0 {
                let a = guest_words(env, *added);
                Some(env.fmt(StringKey::IvPrevAdded, &[("who", &a)]))
            } else {
                let r = guest_words(env, *removed);
                Some(env.fmt(StringKey::IvPrevRemoved, &[("who", &r)]))
            }
        }
        SendPreview::Server { count, host } => {
            let who = guest_words(env, *count);
            Some(env.fmt(
                StringKey::IvPrevServer,
                &[("host", host.as_deref().unwrap_or("")), ("who", &who)],
            ))
        }
        SendPreview::Silent => Some(
            env.t(if existing {
                StringKey::IvPrevSilent
            } else {
                StringKey::IvPrevSilentNew
            })
            .to_owned(),
        ),
        SendPreview::Unchanged => Some(env.t(StringKey::IvPrevPrivate).to_owned()),
    }
}

/// Renders the `SendPreviewLine` + optional silent toggle + optional encryption notice.
pub fn render_send_preview_line(
    editor: &EventEditor,
    preview: &SendPreview,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    let env = &editor.env;
    let p = env.palette();
    let text = preview_text(env, preview, editor.is_existing(), editor.own_address())?;
    let sending = will_send(preview);
    let silent = editor.is_silent();
    let can_toggle_silent = sending || silent;
    let show_enc = sending && !silent && editor.video_call().settings.require_encryption;

    Some(
        div()
            .debug_selector(|| "send-preview-line".into())
            .mt_3()
            .px_2p5()
            .py_2()
            .rounded_md()
            .bg(rgb(p.raised))
            .border_1()
            .border_color(rgb(p.border))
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
                            .flex_1()
                            .fs_xs()
                            .text_color(rgb(if sending { p.text } else { p.text2 }))
                            .child(text),
                    )
                    .when(can_toggle_silent, |el| {
                        el.child(
                            div()
                                .id("editor-toggle-silent")
                                .debug_selector(|| "editor-toggle-silent".into())
                                .cursor_pointer()
                                .fs_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.accent))
                                .on_click(cx.listener(|ed, _, _, cx| {
                                    ed.toggle_silent(cx);
                                }))
                                .child(if silent {
                                    env.t(StringKey::IvNotifyAfterAll)
                                } else {
                                    env.t(StringKey::IvSaveSilent)
                                }),
                        )
                    }),
            )
            .when(show_enc, |el| {
                el.child(
                    div()
                        .debug_selector(|| "send-preview-encryption".into())
                        .fs_xs()
                        .text_color(rgb(p.text3))
                        .child(env.t(StringKey::IvEncNotice)),
                )
            }),
    )
}
