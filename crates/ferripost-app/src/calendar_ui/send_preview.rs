//! What saving an event with guests will send, and to whom, before anything
//! is sent. The scheduling code of `ferripost-dav` decides the same way when
//! it queues the mails, so the line above the buttons and the outcome agree.

use crate::corners::Corners as _;
use std::collections::HashMap;

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Context, Div, div, px, rgb};

use super::editor_fields::link_button;
use super::event_editor::EventEditor;
use super::types::{CalendarAttendee, EventForm};
use crate::icons::{IconKind, icon_with_stroke};
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;

/// A change guests can see that does not move the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailField {
    Title,
    Notes,
    Place,
    Link,
}

/// Lower-case addresses.
type Guests = Vec<String>;

/// Names by lower-case address, for guests who have one.
pub type GuestNames = HashMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendPreview {
    /// No guests, or not the organizer: nothing to say.
    None,
    Invite {
        to: Guests,
    },
    Reschedule {
        to: Guests,
        added: Guests,
        removed: Guests,
    },
    Details {
        to: Guests,
        fields: Vec<DetailField>,
        added: Guests,
        removed: Guests,
    },
    /// The question on save decides.
    Ask {
        to: Guests,
        fields: Vec<DetailField>,
    },
    GuestsOnly {
        added: Guests,
        removed: Guests,
        others: usize,
    },
    /// The calendar server sends the invitations.
    Server {
        to: Guests,
    },
    Silent,
    Unchanged {
        private_changed: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveAction {
    Save,
    Send,
    SendUpdate,
    Silent,
}

/// What an edit changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventDiff {
    pub schedule_changed: bool,
    pub detail_fields: Vec<DetailField>,
    /// Something only the user sees changed: reminder, show as.
    pub private_changed: bool,
    /// Guests, their names or roles.
    pub guests_changed: bool,
}

impl EventDiff {
    pub fn any(&self) -> bool {
        self.schedule_changed
            || !self.detail_fields.is_empty()
            || self.private_changed
            || self.guests_changed
    }
}

pub fn event_diff(
    before: (&EventForm, &[CalendarAttendee]),
    after: (&EventForm, &[CalendarAttendee]),
) -> EventDiff {
    let schedule = |form: &EventForm| {
        (
            form.all_day,
            form.start_date,
            form.end_date,
            // Times of an all-day event mean nothing.
            (!form.all_day).then(|| {
                (
                    form.start_time.clone(),
                    form.end_time.clone(),
                    form.tzid.clone(),
                )
            }),
            form.rec.clone(),
            form.rec_custom.clone(),
        )
    };
    let guest = |guest: &CalendarAttendee| {
        (
            guest.email.to_lowercase(),
            guest.name.clone(),
            guest.role.clone(),
        )
    };
    let (old, new) = (before.0, after.0);
    let details = [
        (DetailField::Title, &old.summary, &new.summary),
        (DetailField::Notes, &old.description, &new.description),
        (DetailField::Place, &old.location, &new.location),
        (DetailField::Link, &old.conference, &new.conference),
    ];
    EventDiff {
        schedule_changed: schedule(old) != schedule(new),
        detail_fields: details
            .into_iter()
            .filter(|(_, old, new)| old.trim() != new.trim())
            .map(|(field, ..)| field)
            .collect(),
        private_changed: old.alarm != new.alarm || old.transparency != new.transparency,
        guests_changed: !before.1.iter().map(guest).eq(after.1.iter().map(guest)),
    }
}

/// Addresses that get the mails: every guest except the organizer. The
/// user's other own addresses count as guests.
pub fn guests_besides_organizer(
    attendees: &[CalendarAttendee],
    organizer: Option<&str>,
) -> Vec<String> {
    attendees
        .iter()
        .map(|guest| guest.email.trim().to_lowercase())
        .filter(|email| organizer.is_none_or(|organizer| !organizer.eq_ignore_ascii_case(email)))
        .collect()
}

pub struct SendPreviewInput<'a> {
    pub existing: bool,
    pub organizer_is_me: bool,
    pub server_sends: bool,
    /// Setting `calendar.guestUpdates` is "auto".
    pub auto_updates: bool,
    /// "Save without notifying" is chosen for this save.
    pub silent: bool,
    /// Without the organizer.
    pub guests_before: Vec<String>,
    pub guests: Vec<String>,
    pub diff: &'a EventDiff,
}

pub fn send_preview(input: SendPreviewInput<'_>) -> SendPreview {
    let SendPreviewInput {
        guests_before,
        guests,
        diff,
        ..
    } = input;
    let (kept, added): (Guests, Guests) = guests
        .iter()
        .cloned()
        .partition(|guest| guests_before.contains(guest));
    let removed: Guests = guests_before
        .into_iter()
        .filter(|guest| !guests.contains(guest))
        .collect();
    if !input.organizer_is_me || (guests.is_empty() && removed.is_empty()) {
        return SendPreview::None;
    }
    if !input.existing {
        return if input.server_sends {
            SendPreview::Server { to: guests }
        } else if input.silent {
            SendPreview::Silent
        } else {
            SendPreview::Invite { to: guests }
        };
    }
    let details = !diff.detail_fields.is_empty();
    if !diff.schedule_changed && !details && added.is_empty() && removed.is_empty() {
        return SendPreview::Unchanged {
            private_changed: diff.private_changed,
        };
    }
    if input.server_sends {
        return SendPreview::Server {
            to: guests.into_iter().chain(removed).collect(),
        };
    }
    if input.silent {
        return SendPreview::Silent;
    }
    if !kept.is_empty() && diff.schedule_changed {
        return SendPreview::Reschedule {
            to: kept,
            added,
            removed,
        };
    }
    if !kept.is_empty() && details {
        let fields = diff.detail_fields.clone();
        return if input.auto_updates {
            SendPreview::Details {
                to: kept,
                fields,
                added,
                removed,
            }
        } else {
            SendPreview::Ask { to: kept, fields }
        };
    }
    SendPreview::GuestsOnly {
        added,
        removed,
        others: kept.len(),
    }
}

/// Whether this save puts a mail in front of guests.
pub fn will_send(preview: &SendPreview) -> bool {
    matches!(
        preview,
        SendPreview::Invite { .. }
            | SendPreview::Reschedule { .. }
            | SendPreview::Details { .. }
            | SendPreview::GuestsOnly { .. }
            | SendPreview::Ask { .. }
    )
}

pub fn save_action(preview: &SendPreview) -> SaveAction {
    match preview {
        SendPreview::Invite { .. } | SendPreview::GuestsOnly { .. } => SaveAction::Send,
        SendPreview::Reschedule { .. } | SendPreview::Details { .. } => SaveAction::SendUpdate,
        SendPreview::Silent => SaveAction::Silent,
        SendPreview::None
        | SendPreview::Ask { .. }
        | SendPreview::Server { .. }
        | SendPreview::Unchanged { .. } => SaveAction::Save,
    }
}

/// `notify_attendees` for the save. `answer` is what the user chose when
/// asked; without it only added and removed guests hear of the change.
pub fn notify_option(preview: &SendPreview, answer: Option<bool>) -> Option<bool> {
    match preview {
        SendPreview::Silent => Some(false),
        SendPreview::Ask { .. } => answer,
        SendPreview::Details { .. } => Some(true),
        _ => None,
    }
}

pub fn save_button_label(env: &ReaderEnv, action: SaveAction) -> &'static str {
    env.t(match action {
        SaveAction::Save => StringKey::CvSave,
        SaveAction::Send => StringKey::IvSaveSend,
        SaveAction::SendUpdate => StringKey::IvSaveSendUpdate,
        SaveAction::Silent => StringKey::IvSaveSilent,
    })
}

/// One or two guests by name ("Ana Ruiz and Bob"), a count from three on.
pub fn guest_words(env: &ReaderEnv, emails: &[String], names: &GuestNames) -> String {
    let name = |email: &String| names.get(email).unwrap_or(email).clone();
    match emails {
        [one] => name(one),
        [a, b] => env.fmt(StringKey::IvAnd, &[("a", &name(a)), ("b", &name(b))]),
        more => env.fmt(StringKey::IvGuestsN, &[("n", &more.len().to_string())]),
    }
}

/// "new title, new place"; with `definite` "the title and the place". At most
/// three, then "and more".
pub fn field_words(env: &ReaderEnv, fields: &[DetailField], definite: bool) -> String {
    let words: Vec<&str> = fields
        .iter()
        .take(3)
        .map(|field| {
            env.t(match (field, definite) {
                (DetailField::Title, false) => StringKey::IvFieldTitle,
                (DetailField::Notes, false) => StringKey::IvFieldNotes,
                (DetailField::Place, false) => StringKey::IvFieldPlace,
                (DetailField::Link, false) => StringKey::IvFieldLink,
                (DetailField::Title, true) => StringKey::IvFieldTitleThe,
                (DetailField::Notes, true) => StringKey::IvFieldNotesThe,
                (DetailField::Place, true) => StringKey::IvFieldPlaceThe,
                (DetailField::Link, true) => StringKey::IvFieldLinkThe,
            })
        })
        .collect();
    if fields.len() > 3 {
        return env.fmt(StringKey::IvFieldsMore, &[("list", &words.join(", "))]);
    }
    match words.split_last() {
        Some((last, first)) if definite && !first.is_empty() => {
            env.fmt(StringKey::IvAnd, &[("a", &first.join(", ")), ("b", last)])
        }
        _ => words.join(", "),
    }
}

/// The line above the buttons; `None` when there is nothing to say.
pub fn preview_text(
    env: &ReaderEnv,
    preview: &SendPreview,
    names: &GuestNames,
    existing: bool,
    from: Option<&str>,
    server_host: &str,
) -> Option<(IconKind, String)> {
    let who = |emails: &[String]| guest_words(env, emails, names);
    let guest_changes =
        |added: &[String], removed: &[String]| match (added.is_empty(), removed.is_empty()) {
            (true, true) => None,
            (false, true) => Some(env.fmt(StringKey::IvPrevAdded, &[("who", &who(added))])),
            (true, false) => Some(env.fmt(StringKey::IvPrevRemoved, &[("who", &who(removed))])),
            (false, false) => Some(env.fmt(
                StringKey::IvPrevAddedRemoved,
                &[("added", &who(added)), ("removed", &who(removed))],
            )),
        };
    let join = |parts: [Option<String>; 2]| {
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        parts.join(" ")
    };
    Some(match preview {
        SendPreview::None
        | SendPreview::Unchanged {
            private_changed: false,
        } => return None,
        SendPreview::Invite { to } => (
            IconKind::Mail,
            env.fmt(
                StringKey::IvPrevInvite,
                &[("who", &who(to)), ("addr", from.unwrap_or("?"))],
            ),
        ),
        SendPreview::Reschedule { to, added, removed } => (
            IconKind::Mail,
            join([
                Some(env.fmt(StringKey::IvPrevReschedule, &[("who", &who(to))])),
                guest_changes(added, removed),
            ]),
        ),
        SendPreview::Details {
            to,
            fields,
            added,
            removed,
        } => (
            IconKind::Mail,
            join([
                Some(env.fmt(
                    StringKey::IvPrevDetails,
                    &[
                        ("who", &who(to)),
                        ("fields", &field_words(env, fields, false)),
                    ],
                )),
                guest_changes(added, removed),
            ]),
        ),
        SendPreview::Ask { to, .. } => (
            IconKind::Info,
            env.fmt(StringKey::IvPrevAsk, &[("who", &who(to))]),
        ),
        SendPreview::GuestsOnly {
            added,
            removed,
            others,
        } => (
            IconKind::Mail,
            join([
                guest_changes(added, removed),
                match others {
                    0 => None,
                    1 => Some(env.t(StringKey::IvPrevOther1).to_owned()),
                    n => Some(env.fmt(StringKey::IvPrevOthers, &[("n", &n.to_string())])),
                },
            ]),
        ),
        SendPreview::Server { to } => (
            IconKind::Server,
            env.fmt(
                StringKey::IvPrevServer,
                &[("host", server_host), ("who", &who(to))],
            ),
        ),
        SendPreview::Silent => (
            IconKind::Info,
            env.t(if existing {
                StringKey::IvPrevSilent
            } else {
                StringKey::IvPrevSilentNew
            })
            .to_owned(),
        ),
        SendPreview::Unchanged {
            private_changed: true,
        } => (IconKind::Info, env.t(StringKey::IvPrevPrivate).to_owned()),
    })
}

/// Who will be told what, with the way to tell nobody.
pub fn render_send_preview_line(
    editor: &EventEditor,
    preview: &SendPreview,
    cx: &mut Context<EventEditor>,
) -> Option<Div> {
    let env = &editor.env;
    let p = env.palette();
    let host = editor
        .scheduling_info()
        .and_then(|info| info.server_host.as_deref());
    let (icon, text) = preview_text(
        env,
        preview,
        &editor.guest_names(),
        editor.is_existing(),
        editor.organizer_address(),
        host.unwrap_or_default(),
    )?;
    let silent = editor.is_silent();
    let can_silence = will_send(preview) && !matches!(preview, SendPreview::Ask { .. });
    let icon_color = if icon == IconKind::Mail {
        p.text
    } else {
        p.text2
    };
    let toggle = (silent || can_silence).then(|| {
        let label = if silent {
            StringKey::IvNotifyAfterAll
        } else {
            StringKey::IvSaveSilent
        };
        link_button("editor-toggle-silent", env.t(label), p)
            .on_click(cx.listener(|editor, _, _, cx| editor.toggle_silent(cx)))
    });
    Some(
        div()
            .debug_selector(|| "send-preview-line".into())
            .flex()
            .items_start()
            .gap(px(7.))
            .mb(px(9.))
            .fs_sm()
            .line_height(gpui::relative(1.45))
            .text_color(rgb(p.text2))
            .child(
                div()
                    .mt(px(3.))
                    .child(icon_with_stroke(icon, 14., 2.1, rgb(icon_color))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .flex_1()
                    .min_w_0()
                    .gap_x(px(4.))
                    .child(div().min_w_0().child(text))
                    .children(toggle),
            ),
    )
}

/// Invitations leave unencrypted although the organization requires
/// encryption.
pub fn render_encryption_notice(env: &ReaderEnv) -> Div {
    let p = env.palette();
    div()
        .debug_selector(|| "send-preview-encryption".into())
        .flex()
        .items_start()
        .gap(px(7.))
        .mb(px(9.))
        .px(px(10.))
        .py(px(8.))
        .corner(4.)
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.pane))
        .fs_xs()
        .line_height(gpui::relative(1.5))
        .text_color(rgb(p.text2))
        .child(div().mt(px(2.)).child(icon_with_stroke(
            IconKind::LockOpen,
            14.,
            2.1,
            rgb(p.accent),
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(env.t(StringKey::IvEncNotice)),
        )
}
