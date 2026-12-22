//! The words of the invitation cards, without any layout.

use chrono::NaiveDate;
use ferripost_core::i18n::StringKey;
use ferripost_dav::itip::{AnswerAs, WeekStripData, WeekStripDay, WeekStripEvent};

use crate::calendar_ui::format::{full_day, hhmm, meeting_day, short_day_month, weekday_short};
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

/// "{n}" stands for the seconds in the text of a countdown.
pub const SECONDS: &str = "{n}";

/// "Accepted", "Maybe" or "Declined".
pub fn answer_word(answer: RsvpPartstat) -> StringKey {
    match answer {
        RsvpPartstat::Accepted => StringKey::IcHeldAccepted,
        RsvpPartstat::Tentative => StringKey::IcHeldMaybe,
        RsvpPartstat::Declined => StringKey::IcHeldDeclined,
    }
}

/// The first name, for texts that speak to one person.
pub fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

pub fn title(env: &ReaderEnv, inv: &InvitationView) -> String {
    inv.summary
        .clone()
        .unwrap_or_else(|| env.t(StringKey::IcUntitled).to_owned())
}

/// The toast while an answer waits: "Accepted Planning. Jonas hears in 9 s."
pub fn held_toast(
    env: &ReaderEnv,
    inv: &InvitationView,
    answer: RsvpPartstat,
    silent: bool,
) -> String {
    let key = match answer {
        _ if silent => StringKey::IcToastSilent,
        RsvpPartstat::Accepted => StringKey::IcToastAccepted,
        RsvpPartstat::Tentative => StringKey::IcToastMaybe,
        RsvpPartstat::Declined => StringKey::IcToastDeclined,
    };
    env.fmt(
        key,
        &[
            ("title", &title(env, inv)),
            ("organizer", &organizer_name(env, inv)),
            ("s", SECONDS),
        ],
    )
}

/// "17 Dec 2026, 14:05" / "17. Dez. 2026, 14:05".
pub fn date_and_time(env: &ReaderEnv, at_ms: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp_millis(at_ms) else {
        return String::new();
    };
    let day = at.with_timezone(&chrono::Local).date_naive();
    let date = crate::calendar_ui::format::medium_date(env.lang, day);
    format!("{date}, {}", hhmm(at_ms))
}

/// What the More menu sets for the next answer.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AnswerOptions {
    pub silent: bool,
    pub comment_open: bool,
    pub comment: String,
    pub calendar_id: Option<i64>,
    /// Answer this one meeting of the series only (its RECURRENCE-ID).
    pub occurrence: Option<String>,
    /// Another of the user's addresses than the one the card suggests.
    pub answer_as: Option<String>,
}

/// "{organizer} gets your answer. Accept or Maybe puts it in {calendar}."
pub fn tell_line(env: &ReaderEnv, inv: &InvitationView, options: &AnswerOptions) -> String {
    let organizer = organizer_name(env, inv);
    let who = if inv.server_handles_reply {
        StringKey::IcTellServer
    } else if options.silent {
        StringKey::IcTellSilent
    } else {
        StringKey::IcTell
    };
    let mut parts = vec![env.fmt(who, &[("organizer", &organizer)])];
    let chosen = options.calendar_id.or(inv.suggested_calendar_id);
    if let Some(event) = &inv.local_event {
        parts.push(env.fmt(
            StringKey::IcTellStays,
            &[("calendar", &event.calendar_name)],
        ));
    } else if let Some(calendar) = inv.calendars.iter().find(|c| Some(c.id) == chosen) {
        let key = if inv.calendar_remembered && options.calendar_id.is_none() {
            StringKey::IcTellCalendarRemembered
        } else {
            StringKey::IcTellCalendar
        };
        parts.push(env.fmt(key, &[("calendar", &calendar.name)]));
    }
    if inv.rrule.is_some() && inv.recurrence_id.is_none() {
        parts.push(env.t(StringKey::IcTellSeries).to_owned());
    }
    parts.join(" ")
}

/// "You accepted · in Work · Jonas was told at 09:12"
pub fn answered_line(env: &ReaderEnv, inv: &InvitationView, answer: RsvpPartstat) -> String {
    let organizer = organizer_name(env, inv);
    let organizer = [("organizer", organizer.as_str())];
    let you = match answer {
        RsvpPartstat::Accepted => StringKey::IcYouAccepted,
        RsvpPartstat::Tentative => StringKey::IcYouMaybe,
        RsvpPartstat::Declined => StringKey::IcYouDeclined,
    };
    let mut parts = vec![env.t(you).to_owned()];
    if answer == RsvpPartstat::Declined {
        parts.push(env.t(StringKey::IcMovedToDeclined).to_owned());
    } else if let Some(event) = &inv.local_event {
        let place = env.fmt(
            StringKey::IcInCalendar,
            &[("calendar", &event.calendar_name)],
        );
        parts.push(if answer == RsvpPartstat::Tentative {
            format!("{place}, {}", env.t(StringKey::IcShownTentative))
        } else {
            place
        });
    }
    if inv.responded_silent {
        parts.push(env.fmt(StringKey::IcNotTold, &organizer));
    } else if inv.server_handles_reply {
        parts.push(env.fmt(StringKey::IcToldByServer, &organizer));
    } else if inv.reply_queued {
        parts.push(env.fmt(StringKey::IcReplyWaiting, &organizer));
    } else if let Some(at) = inv.responded_at.filter(|_| inv.reply_error.is_none()) {
        let time = hhmm(at);
        parts.push(env.fmt(StringKey::IcToldAt, &[organizer[0], ("time", &time)]));
    }
    parts.join(" · ")
}

/// The note about the answering address: shown when the user is not among the
/// guests (a list, an alias) or chose another address under More.
pub fn answer_as_note(
    env: &ReaderEnv,
    inv: &InvitationView,
    options: &AnswerOptions,
) -> Option<String> {
    let suggested: &AnswerAs = inv
        .answer_as
        .as_ref()
        .filter(|_| !inv.server_handles_reply)?;
    let address = options.answer_as.as_ref().or(suggested.address.as_ref())?;
    let chosen = options.answer_as.is_some() && options.answer_as != suggested.address;
    if suggested.invited && !chosen {
        return None;
    }
    let lead = match &suggested.through {
        _ if chosen => env.fmt(StringKey::IcAsChosen, &[("address", address)]),
        Some(through) => env.fmt(
            StringKey::IcAsThrough,
            &[("through", through), ("address", address)],
        ),
        None => env.fmt(StringKey::IcAsNotGuest, &[("address", address)]),
    };
    Some(if suggested.choices.len() > 1 {
        format!("{lead} {}", env.t(StringKey::IcAsChange))
    } else {
        lead
    })
}

/// "Tue 13 Oct: Maybe · Wed 14 Oct: Declined"
pub fn other_answers(env: &ReaderEnv, inv: &InvitationView) -> String {
    let answers: Vec<String> = inv
        .occurrence_answers
        .iter()
        .map(|one| {
            let day = meeting_day(&one.recurrence_id, env.lang);
            format!("{day}: {}", env.t(answer_word(one.partstat)))
        })
        .collect();
    format!(
        "{} {}",
        env.t(StringKey::IcOtherAnswers),
        answers.join(" · ")
    )
}

/// Why the last reply did not get through.
pub fn reply_failed(env: &ReaderEnv, inv: &InvitationView) -> Option<String> {
    let error = inv.reply_error.as_ref()?;
    let organizer = organizer_name(env, inv);
    let reason: Vec<&str> = [error.code.as_deref(), error.reason.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    if reason.is_empty() {
        return Some(env.fmt(
            StringKey::IcReplyFailedNoReason,
            &[("organizer", &organizer)],
        ));
    }
    let key = if error.rejected {
        StringKey::IcReplyFailed
    } else {
        StringKey::IcReplyNotSent
    };
    Some(env.fmt(
        key,
        &[("organizer", &organizer), ("reason", &reason.join(" "))],
    ))
}

/// "14:00–15:00", or only the start of an event without length.
pub fn hours(start_utc: i64, end_utc: i64) -> String {
    if end_utc > start_utc {
        format!("{}–{}", hhmm(start_utc), hhmm(end_utc))
    } else {
        hhmm(start_utc)
    }
}

/// "Mon 5" / "Mo 5."
pub fn cell_name(env: &ReaderEnv, day: NaiveDate) -> String {
    use chrono::Datelike as _;
    let dot = env.label(".", "");
    format!("{} {}{dot}", weekday_short(env.lang, day), day.day())
}

/// What a day of the week strip says: "free", the one event, or how many.
pub fn cell_text(env: &ReaderEnv, day: &WeekStripDay) -> String {
    match (day.count, day.events.first()) {
        (0, _) => env.t(StringKey::IcWeekFree).to_owned(),
        (1, Some(event)) if !event.summary.is_empty() => event.summary.clone(),
        (1, _) => env.t(StringKey::IcWeekOne).to_owned(),
        (n, _) => env.fmt(StringKey::IcWeekCount, &[("n", &n.to_string())]),
    }
}

fn event_words(env: &ReaderEnv, event: &WeekStripEvent) -> String {
    let title = if event.summary.is_empty() {
        env.t(StringKey::IcWeekNoTitle)
    } else {
        &event.summary
    };
    if event.all_day {
        format!("{title} ({})", env.t(StringKey::IcWeekAllDay))
    } else {
        format!("{title} {}", hhmm(event.start_utc))
    }
}

/// What the user already has on the days the event covers, the first three
/// by name, and how many that are. For one day the events carry their time
/// only; for several the day is named too.
pub fn week_summary(env: &ReaderEnv, week: &WeekStripData) -> (usize, String) {
    let single = week.days.len() == 1;
    let covered = || week.days.iter().filter(|day| day.in_event);
    let busy: usize = covered().map(|day| day.count).sum();
    let mut text = if busy == 0 {
        let none = if single {
            StringKey::IcWeekNoneDay
        } else {
            StringKey::IcWeekNoneDays
        };
        env.t(none).to_owned()
    } else {
        let named: Vec<String> = covered()
            .flat_map(|day| day.events.iter().map(move |event| (day.day, event)))
            .take(3)
            .map(|(day, event)| {
                let words = event_words(env, event);
                if single {
                    words
                } else {
                    format!("{words} ({})", short_day_month(env.lang, day))
                }
            })
            .collect();
        let key = match (single, busy) {
            (true, 1) => StringKey::IcWeekBusyDayOne,
            (true, _) => StringKey::IcWeekBusyDay,
            (false, 1) => StringKey::IcWeekBusyDaysOne,
            (false, _) => StringKey::IcWeekBusyDays,
        };
        let list = named.join(if single { ", " } else { "; " });
        let text = env.fmt(key, &[("n", &busy.to_string()), ("list", &list)]);
        match busy - named.len() {
            0 => text,
            more => format!(
                "{text} {}",
                env.fmt(StringKey::IcWeekMore, &[("n", &more.to_string())])
            ),
        }
    };
    if week.days_beyond > 0 {
        let beyond = week.days_beyond.to_string();
        text = format!(
            "{text} {}",
            env.fmt(StringKey::IcWeekBeyond, &[("n", &beyond)])
        );
    }
    (busy, text)
}

/// "Your Monday, 5 January"
pub fn day_heading(env: &ReaderEnv, day: NaiveDate) -> String {
    env.fmt(
        StringKey::IcDayHeading,
        &[("day", &full_day(env.lang, day))],
    )
}
