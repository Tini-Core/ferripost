//! When, where, how to join, who is invited and the notes.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, HighlightStyle, Window, div, px, rgb};

use super::parts::{
    ButtonTone, button, changed_mark, link, marked, quiet, rich, small_icon, strong, struck,
};
use super::{InvitationCard, InvitationEvent};
use crate::calendar_ui::format::{format_invitation_when, recurrence_summary};
use crate::calendar_ui::types::{InvitationChangeField, InvitationMethod};
use crate::icons::IconKind;
use crate::reader::ReaderEnv;
use crate::type_scale::TypeScale as _;

const GUESTS_SHOWN: usize = 3;
const NOTES_SHOWN: usize = 400;

/// Rows of a label and what it says, the labels as wide as the widest.
pub fn rows(env: &ReaderEnv, rows: Vec<(StringKey, AnyElement)>, window: &Window) -> Div {
    let p = env.palette();
    let style = window.text_style();
    let size = gpui::rems(13. / 16.).to_pixels(window.rem_size());
    let width = rows
        .iter()
        .map(|(key, _)| {
            let label = env.t(*key);
            let run = style.to_run(label.len());
            window
                .text_system()
                .shape_line(label.into(), size, &[run], None)
                .width
        })
        .max()
        .unwrap_or_default();
    div()
        .debug_selector(|| "inv-rows".into())
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(16.))
        .pb(px(10.))
        .fs_md()
        .line_height(gpui::relative(1.5))
        .children(rows.into_iter().map(|(key, value)| {
            div()
                .flex()
                // Aligned by hand: a baseline is that of the last line here.
                .items_start()
                .gap(px(14.))
                .child(
                    div()
                        .flex_none()
                        .pt(px(1.))
                        .w(width + px(1.))
                        .fs_sm()
                        .text_color(rgb(p.text2))
                        .child(env.t(key)),
                )
                .child(div().flex_1().min_w_0().child(value))
        }))
}

fn line() -> Div {
    div().flex().flex_wrap().items_baseline().gap_x(px(6.))
}

/// The old value struck through above the new one.
fn changed_value(env: &ReaderEnv, old: Option<String>, now: &str) -> AnyElement {
    div()
        .children(old.map(|old| rich(&[(&old, struck(env))])))
        .child(
            line()
                .child(rich(&[(now, marked(env))]))
                .child(changed_mark(env, StringKey::IcChanged)),
        )
        .into_any_element()
}

impl InvitationCard {
    pub(super) fn detail_rows(&self, window: &Window, cx: &Context<Self>) -> Div {
        let values = [
            (StringKey::IcRowWhen, self.when()),
            (StringKey::IcRowWhere, self.place()),
            self.meeting_link(cx),
            (StringKey::IcRowGuests, self.guests(cx)),
            (StringKey::IcRowNotes, self.notes(cx)),
        ];
        let shown = values
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)));
        rows(&self.env, shown.collect(), window)
    }

    fn changed(&self, field: InvitationChangeField) -> bool {
        self.inv.changes.contains(&field)
    }

    fn when(&self) -> Option<AnyElement> {
        let (env, inv) = (&self.env, &self.inv);
        let when = format_invitation_when(
            inv.start_utc,
            inv.end_utc,
            inv.all_day,
            inv.start_day,
            inv.end_day,
            env.lang,
        );
        if when.is_empty() {
            return None;
        }
        let repeats = recurrence_summary(inv.rrule.as_deref(), env.lang);
        let time_changed = self.changed(InvitationChangeField::Time);
        if let Some(previous) = inv.previous.as_ref().filter(|_| time_changed) {
            let old = format_invitation_when(
                previous.start_utc,
                previous.end_utc,
                false,
                None,
                None,
                env.lang,
            );
            let old = (!previous.all_day && !old.is_empty()).then_some(old);
            let repeats = repeats.map(|text| rich(&[(&text, quiet(env))]));
            return Some(
                div()
                    .child(changed_value(env, old, &when))
                    .children(repeats)
                    .into_any_element(),
            );
        }
        let repeats = repeats.map(|text| format!(" · {text}")).unwrap_or_default();
        let text = rich(&[(&when, strong(env)), (&repeats, quiet(env))]);
        let marker = self
            .changed(InvitationChangeField::Repeat)
            .then(|| changed_mark(env, StringKey::IcChanged));
        Some(line().child(text).children(marker).into_any_element())
    }

    fn place(&self) -> Option<AnyElement> {
        let place = self.inv.location.clone();
        if !self.changed(InvitationChangeField::Location) {
            return place.map(IntoElement::into_any_element);
        }
        let old = self
            .inv
            .previous
            .as_ref()
            .and_then(|previous| previous.location.clone());
        if place.is_none() && old.is_none() {
            return None;
        }
        let now = place.as_deref().unwrap_or("—");
        Some(changed_value(&self.env, old, now))
    }

    fn meeting_link(&self, cx: &Context<Self>) -> (StringKey, Option<AnyElement>) {
        let env = &self.env;
        let p = env.palette();
        let Some(call) = &self.inv.conference else {
            return (StringKey::IcRowJoin, None);
        };
        let marker = self
            .changed(InvitationChangeField::Conference)
            .then(|| changed_mark(env, StringKey::IcNewLink));
        let address = || {
            div()
                .fs_xs()
                .line_height(gpui::relative(1.45))
                .text_color(rgb(p.text2))
                .child(call.url.clone())
        };
        let hint = |key| {
            div()
                .mt(px(2.))
                .fs_sm()
                .text_color(rgb(p.text2))
                .child(env.t(key))
        };
        let Some(provider) = &call.provider else {
            // Named as the meeting, but not on a known service: text only.
            let value = div()
                .child(line().child(address()).children(marker))
                .child(hint(StringKey::IcJoinUnknown));
            return (StringKey::IcRowLink, Some(value.into_any_element()));
        };
        let label = if provider.is_empty() {
            env.t(StringKey::IcJoinPlain).to_owned()
        } else {
            env.fmt(StringKey::IcJoinProvider, &[("provider", provider)])
        };
        let join = button(env, "inv-join", "", ButtonTone::Primary, true)
            .child(small_icon(IconKind::Camera, p.on_accent))
            .child(label)
            .on_click(self.go(InvitationEvent::Join(call.url.clone()), cx));
        let value = div()
            .child(line().child(join).children(marker))
            .child(address().mt(px(4.)))
            .when(call.from_text, |el| {
                el.child(hint(StringKey::IcJoinFromText))
            });
        (StringKey::IcRowJoin, Some(value.into_any_element()))
    }

    fn guests(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (env, inv) = (&self.env, &self.inv);
        let guests = &inv.attendees;
        if inv.method == InvitationMethod::Reply || guests.is_empty() {
            return None;
        }
        let foldable = guests.len() > GUESTS_SHOWN;
        let shown = if self.all_guests {
            guests.len()
        } else {
            guests.len().min(GUESTS_SHOWN)
        };
        let names: Vec<&str> = guests[..shown]
            .iter()
            .map(|guest| guest.name.as_deref().unwrap_or(&guest.email))
            .collect();
        let more = |hidden: usize| env.fmt(StringKey::IcGuestsMore, &[("n", &hidden.to_string())]);
        let hidden = inv.attendee_count.saturating_sub(shown);
        // The card carries only the first guests of a long list.
        let rest = if self.all_guests && hidden > 0 {
            format!(" {}", more(hidden))
        } else {
            String::new()
        };
        let count = inv.attendee_count.to_string();
        let names = format!(" · {}{rest}", names.join(", "));
        let toggle = foldable.then(|| {
            let label = if self.all_guests {
                env.t(StringKey::IcGuestsFewer).to_owned()
            } else {
                more(hidden)
            };
            link(env, "inv-guests-toggle", label, true)
                .on_click(self.change(|card, _| card.all_guests = !card.all_guests, cx))
        });
        let text = rich(&[(&count, HighlightStyle::default()), (&names, quiet(env))]);
        Some(line().child(text).children(toggle).into_any_element())
    }

    fn notes(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let env = &self.env;
        let notes = self
            .inv
            .description
            .as_deref()
            .filter(|notes| !notes.trim().is_empty())?;
        let cut = notes.char_indices().nth(NOTES_SHOWN).map(|(at, _)| at);
        let text = match cut.filter(|_| !self.all_notes) {
            Some(at) => format!("{}…", &notes[..at]),
            None => notes.to_owned(),
        };
        let toggle = cut.map(|_| {
            let label = if self.all_notes {
                StringKey::IcNotesLess
            } else {
                StringKey::IcNotesAll
            };
            link(env, "inv-notes-toggle", env.t(label), true)
                .on_click(self.change(|card, _| card.all_notes = !card.all_notes, cx))
        });
        let marker = self
            .changed(InvitationChangeField::Description)
            .then(|| changed_mark(env, StringKey::IcChanged));
        Some(
            div()
                .fs_sm()
                .child(text)
                .child(line().children(marker).children(toggle))
                .into_any_element(),
        )
    }
}
