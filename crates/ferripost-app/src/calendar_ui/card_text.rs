//! Shared text and helper functions of the invitation cards: card kind
//! classification, header lines, change words, detail rows and the undo
//! countdown.

use ferripost_core::i18n::StringKey;
use gpui::prelude::*;
use gpui::{Div, FontWeight, div, px, rgb};

use crate::calendar_ui::format::{format_invitation_when, recurrence_summary};
use crate::calendar_ui::types::{
    InvitationChangeField, InvitationMethod, InvitationState, InvitationView, RsvpPartstat,
};
use crate::reader::ReaderEnv;

/// The card kind badge (`cardKind`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardKind {
    Invitation,
    Update,
    Series,
    Accepted,
    Maybe,
    Declined,
    Outdated,
    Canceled,
    Reply,
    Proposal,
}

impl CardKind {
    /// The badge label key.
    pub fn label_key(self) -> StringKey {
        match self {
            Self::Invitation => StringKey::IcKindInvitation,
            Self::Update => StringKey::IcKindUpdate,
            Self::Series => StringKey::IcKindSeries,
            Self::Accepted => StringKey::IcKindAccepted,
            Self::Maybe => StringKey::IcKindMaybe,
            Self::Declined => StringKey::IcKindDeclined,
            Self::Outdated => StringKey::IcKindOutdated,
            Self::Canceled => StringKey::IcKindCanceled,
            Self::Reply => StringKey::IcKindReply,
            Self::Proposal => StringKey::IcKindProposal,
        }
    }
}

/// The answer the card shows as given (never one that is still held).
pub fn given_answer(inv: &InvitationView) -> Option<RsvpPartstat> {
    if inv.method != InvitationMethod::Request || inv.needs_new_answer {
        return None;
    }
    if inv.state == InvitationState::Responded {
        return inv
            .responded_partstat
            .as_deref()
            .and_then(RsvpPartstat::parse);
    }
    inv.local_event
        .as_ref()
        .and_then(|e| e.my_partstat.as_deref())
        .and_then(RsvpPartstat::parse)
}

/// Classify the card (`cardKind`).
pub fn card_kind(inv: &InvitationView) -> CardKind {
    if inv.method == InvitationMethod::Cancel {
        return CardKind::Canceled;
    }
    if inv.method == InvitationMethod::Reply {
        return CardKind::Reply;
    }
    if inv.method == InvitationMethod::Counter {
        return CardKind::Proposal;
    }
    if inv.outdated {
        return CardKind::Outdated;
    }
    if let Some(given) = given_answer(inv) {
        return match given {
            RsvpPartstat::Accepted => CardKind::Accepted,
            RsvpPartstat::Tentative => CardKind::Maybe,
            RsvpPartstat::Declined => CardKind::Declined,
        };
    }
    if !inv.changes.is_empty() {
        return CardKind::Update;
    }
    if inv.rrule.is_some() {
        return CardKind::Series;
    }
    CardKind::Invitation
}

/// The organizer's display name (`organizerName`).
pub fn organizer_name(env: &ReaderEnv, inv: &InvitationView) -> String {
    inv.organizer_name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .or_else(|| inv.organizer_email.clone())
        .unwrap_or_else(|| env.t(StringKey::IcSomeone).to_owned())
}

/// The words of a change list (`changeWords`).
pub fn change_words(env: &ReaderEnv, changes: &[InvitationChangeField], fresh: bool) -> String {
    let words: Vec<&str> = changes
        .iter()
        .map(|c| {
            let key = match (c, fresh) {
                (InvitationChangeField::Time, false) => StringKey::IcWhatTime,
                (InvitationChangeField::Time, true) => StringKey::IcNewTime,
                (InvitationChangeField::Repeat, false) => StringKey::IcWhatRepeat,
                (InvitationChangeField::Repeat, true) => StringKey::IcNewRepeat,
                (InvitationChangeField::Summary, false) => StringKey::IcWhatTitle,
                (InvitationChangeField::Summary, true) => StringKey::IcNewTitle,
                (InvitationChangeField::Location, false) => StringKey::IcWhatPlace,
                (InvitationChangeField::Location, true) => StringKey::IcNewPlace,
                (InvitationChangeField::Description, false) => StringKey::IcWhatNotes,
                (InvitationChangeField::Description, true) => StringKey::IcNewNotes,
                (InvitationChangeField::Conference, false) => StringKey::IcWhatLink,
                (InvitationChangeField::Conference, true) => StringKey::IcNewLinkWhat,
            };
            env.t(key)
        })
        .collect();
    match words.len() {
        0 => String::new(),
        1 => words[0].to_owned(),
        _ => {
            let (last, init) = words.split_last().unwrap_or((&"", &[]));
            format!("{} {} {}", init.join(", "), env.t(StringKey::IcAnd), last)
        }
    }
}

/// The line under the title (`headerLine`).
pub fn header_line(env: &ReaderEnv, inv: &InvitationView) -> String {
    let organizer = organizer_name(env, inv);
    match inv.method {
        InvitationMethod::Cancel => env.fmt(StringKey::IcCanceledBy, &[("organizer", &organizer)]),
        InvitationMethod::Reply => {
            let name = inv
                .reply
                .as_ref()
                .and_then(|r| r.name.clone().or_else(|| Some(r.email.clone())))
                .unwrap_or(organizer);
            env.fmt(StringKey::IcReplyFrom, &[("name", &name)])
        }
        InvitationMethod::Counter => env.fmt(StringKey::IcProposalFrom, &[("name", &organizer)]),
        _ => {
            if !inv.changes.is_empty() {
                return env.fmt(
                    StringKey::IcUpdatedBy,
                    &[
                        ("organizer", &organizer),
                        ("what", &change_words(env, &inv.changes, false)),
                    ],
                );
            }
            let organizer_listed = inv.attendees.iter().any(|a| {
                inv.organizer_email
                    .as_deref()
                    .is_some_and(|o| a.email.eq_ignore_ascii_case(o))
            });
            let others = inv
                .attendee_count
                .saturating_sub(1 + if organizer_listed { 1 } else { 0 });
            match others {
                0 => env.fmt(StringKey::IcInvitesYou, &[("organizer", &organizer)]),
                1 => env.fmt(StringKey::IcInvitesYouOne, &[("organizer", &organizer)]),
                n => env.fmt(
                    StringKey::IcInvitesYouMany,
                    &[("organizer", &organizer), ("n", &n.to_string())],
                ),
            }
        }
    }
}

/// Seconds left in an undo window (`useSecondsLeft`): 0 without one.
pub fn seconds_left(sends_at: Option<i64>, now_ms: i64) -> i64 {
    match sends_at {
        None => 0,
        Some(until) => ((until - now_ms) as f64 / 1000.0).ceil().max(0.0) as i64,
    }
}

/// A boxed remark on the card (`CardNote`).
pub fn card_note(text: &str, warn: bool, p: &crate::theme::Palette) -> Div {
    div()
        .debug_selector(|| {
            if warn {
                "inv-note-warn".into()
            } else {
                "inv-note".into()
            }
        })
        .flex()
        .items_start()
        .gap_2()
        .mt_2()
        .px_2()
        .py_1p5()
        .rounded_md()
        .when(warn, |el| el.bg(rgb(p.warning_subtle)))
        .when(!warn, |el| el.bg(rgb(p.hover)))
        .child(div().text_xs().child(if warn { "⚠" } else { "ℹ" }))
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(rgb(p.text2))
                .child(text.to_owned()),
        )
}

/// The user's hours around a timed event (`DayStrip`): a compact row of
/// hour cells with the user's other events marked and clashes highlighted.
pub fn day_strip(
    env: &ReaderEnv,
    day: &crate::calendar_ui::types::DayStripData,
    p: &crate::theme::Palette,
) -> Div {
    let _ = env;
    let mut cells: Vec<Div> = Vec::new();
    // One cell per hour across the event's day span (08–20 working hours).
    for hour in 8..20 {
        let hour_start = day.start_utc + (hour - 8) * 3_600_000;
        let busy = day
            .events
            .iter()
            .any(|e| e.start_utc < hour_start + 3_600_000 && e.end_utc > hour_start);
        let clash = day
            .events
            .iter()
            .any(|e| e.clash && e.start_utc < hour_start + 3_600_000 && e.end_utc > hour_start);
        cells.push(
            div()
                .flex_1()
                .h(px(10.))
                .rounded_sm()
                .when(clash, |el| el.bg(rgb(p.danger)))
                .when(busy && !clash, |el| el.bg(rgb(p.warning)))
                .when(!busy, |el| el.bg(rgb(p.border))),
        );
    }
    div()
        .debug_selector(|| "day-strip".into())
        .flex()
        .items_center()
        .gap_0p5()
        .mt_2()
        .children(cells)
}

/// The user's days around an all-day event (`WeekStrip`): a compact row of
/// day cells with the user's other events marked.
pub fn week_strip(
    env: &ReaderEnv,
    week: &crate::calendar_ui::types::WeekStripData,
    p: &crate::theme::Palette,
) -> Div {
    let mut cells: Vec<Div> = Vec::new();
    for day in &week.days {
        let label = crate::calendar_ui::format::weekday_short_upper(env.lang, day.day);
        cells.push(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.text3))
                        .child(label.chars().take(1).collect::<String>()),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(10.))
                        .rounded_sm()
                        .when(day.in_event, |el| el.bg(rgb(p.accent)))
                        .when(!day.in_event && day.count > 0, |el| el.bg(rgb(p.warning)))
                        .when(!day.in_event && day.count == 0, |el| el.bg(rgb(p.border))),
                ),
        );
    }
    div()
        .debug_selector(|| "week-strip".into())
        .flex()
        .items_center()
        .gap_1()
        .mt_2()
        .children(cells)
}

/// A line at the card's foot (`StateLine`).
pub fn state_line(icon: &str, text: &str, p: &crate::theme::Palette) -> Div {
    div()
        .debug_selector(|| "inv-state".into())
        .flex()
        .items_start()
        .gap_2()
        .mt_2()
        .child(div().text_xs().child(icon.to_owned()))
        .child(
            div()
                .flex_1()
                .text_xs()
                .text_color(rgb(p.text2))
                .child(text.to_owned()),
        )
}

/// A note banner with a trailing interactive action element.
pub fn card_note_with_action(
    text: &str,
    warn: bool,
    action: gpui::AnyElement,
    p: &crate::theme::Palette,
) -> Div {
    card_note(text, warn, p).child(action)
}

/// Callback invoked when the user clicks a trusted video-call Join button.
pub type JoinUrlHandler = std::rc::Rc<dyn Fn(&str, &mut gpui::Window, &mut gpui::App)>;

/// The detail rows (`DetailRows`): when, where, join, guests, notes.
pub fn detail_rows(env: &ReaderEnv, inv: &InvitationView, p: &crate::theme::Palette) -> Div {
    detail_rows_with_join(env, inv, None, p)
}

/// Detail rows with an optional clickable Join handler for known providers.
pub fn detail_rows_with_join(
    env: &ReaderEnv,
    inv: &InvitationView,
    on_join: Option<JoinUrlHandler>,
    p: &crate::theme::Palette,
) -> Div {
    let when = format_invitation_when(
        inv.start_utc,
        inv.end_utc,
        inv.all_day,
        inv.start_day,
        inv.end_day,
        env.lang,
    );
    let repeats = recurrence_summary(inv.rrule.as_deref(), env.lang);
    let changed = |f: InvitationChangeField| inv.changes.contains(&f);

    let mut rows: Vec<Div> = Vec::new();
    let make_row = |label: &str, value: String| {
        div()
            .flex()
            .gap_2()
            .py_0p5()
            .child(
                div()
                    .flex_none()
                    .w(px(72.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.text3))
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(rgb(p.text))
                    .child(value),
            )
    };

    if !when.is_empty() {
        let mut value = when.clone();
        if let Some(rep) = &repeats {
            value += &format!(" · {rep}");
            if changed(InvitationChangeField::Repeat) {
                value += &format!(" ({})", env.t(StringKey::IcChanged));
            }
        }
        rows.push(make_row(env.t(StringKey::IcRowWhen), value));
    }
    if let Some(loc) = &inv.location {
        let mut value = loc.clone();
        if changed(InvitationChangeField::Location) {
            value += &format!(" ({})", env.t(StringKey::IcChanged));
        }
        rows.push(make_row(env.t(StringKey::IcRowWhere), value));
    }
    if let Some(conf) = &inv.conference {
        let new_link_badge = changed(InvitationChangeField::Conference)
            .then(|| format!(" ({})", env.t(StringKey::IcNewLink)));
        match &conf.provider {
            Some(provider) => {
                let join_label = if provider.is_empty() {
                    env.t(StringKey::IcJoinPlain).to_owned()
                } else {
                    env.fmt(StringKey::IcJoinProvider, &[("provider", provider)])
                };
                let url = conf.url.clone();
                let on_join = on_join.clone();
                let from_text = conf.from_text;
                let mut col = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("inv-join")
                                    .debug_selector(|| "inv-join".into())
                                    .cursor_pointer()
                                    .px_2p5()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(p.accent))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(p.on_accent))
                                    .on_click(move |_, window, cx| {
                                        if let Some(cb) = &on_join {
                                            cb(&url, window, cx);
                                        } else if let Some(safe) =
                                            ferripost_core::https_address(Some(&url))
                                        {
                                            cx.open_url(&safe);
                                        }
                                    })
                                    .child(join_label),
                            )
                            .when_some(new_link_badge, |el, badge| {
                                el.child(div().text_xs().text_color(rgb(p.accent)).child(badge))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(conf.url.clone()),
                    );
                if from_text {
                    col = col.child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.text3))
                            .child(env.t(StringKey::IcJoinFromText)),
                    );
                }
                rows.push(
                    div()
                        .flex()
                        .gap_2()
                        .py_0p5()
                        .child(
                            div()
                                .flex_none()
                                .w(px(72.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.text3))
                                .child(env.t(StringKey::IcRowJoin).to_owned()),
                        )
                        .child(col),
                );
            }
            None => {
                let mut value = format!("{} — {}", conf.url, env.t(StringKey::IcJoinUnknown));
                if let Some(badge) = new_link_badge {
                    value.push_str(&badge);
                }
                rows.push(make_row(env.t(StringKey::IcRowLink), value));
            }
        }
    }
    if !inv.attendees.is_empty() && inv.method != InvitationMethod::Reply {
        let shown: Vec<String> = inv
            .attendees
            .iter()
            .take(3)
            .map(|a| a.name.clone().unwrap_or_else(|| a.email.clone()))
            .collect();
        let mut value = format!("{} · {}", inv.attendee_count, shown.join(", "));
        let hidden = inv.attendee_count.saturating_sub(shown.len());
        if hidden > 0 {
            value += &format!(
                " {}",
                env.fmt(StringKey::IcGuestsMore, &[("n", &hidden.to_string())])
            );
        }
        rows.push(make_row(env.t(StringKey::IcRowGuests), value));
    }
    if let Some(notes) = &inv.description
        && !notes.is_empty()
    {
        let truncated: String = notes.chars().take(400).collect();
        let mut value = truncated;
        if notes.chars().count() > 400 {
            value += "…";
        }
        if changed(InvitationChangeField::Description) {
            value += &format!(" ({})", env.t(StringKey::IcChanged));
        }
        rows.push(make_row(env.t(StringKey::IcRowNotes), value));
    }

    div()
        .debug_selector(|| "inv-rows".into())
        .flex()
        .flex_col()
        .mt_2()
        .children(rows)
}
