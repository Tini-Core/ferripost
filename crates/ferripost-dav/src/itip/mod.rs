//! iTIP/iMIP (RFC 5546/6047): parse incoming invitations, build REPLY /
//! REQUEST / CANCEL / COUNTER / DECLINECOUNTER / PUBLISH / VFREEBUSY.
//!
//! Security requirement: automatic application of organizer
//! REQUEST updates AND incoming attendee REPLYs requires
//! `sender_domain_verified == true` (aligned DMARC/DKIM from a trusted
//! `authserv-id`). Unverified replies are flagged for user confirmation
//! instead of silently flipping PARTSTAT.

pub mod answer_as;
pub mod answers;
pub mod declined;
pub mod delivery;
pub mod event_suggestions;
pub mod events;
pub mod freebusy;
pub mod guest_mail;
pub mod identity;
pub mod intake;
pub mod invitation_types;
pub mod invitation_view;
pub mod invitations;
pub mod invite_mail;
pub mod invite_mail_model;
pub mod mailer;
pub mod meeting;
pub mod occurrence;
pub mod organizer;
pub mod organizer_tools;
pub mod proposal_actions;
pub mod proposals;
pub mod respond;
pub mod scheduling;
pub mod stored_copy;
pub mod updates;

pub use answers::*;
pub use declined::*;
pub use delivery::*;
pub use event_suggestions::*;
pub use events::*;
pub use freebusy::*;
pub use guest_mail::*;
pub use identity::*;
pub use intake::*;
pub use invitation_types::*;
pub use invitation_view::*;
pub use invitations::*;
pub use invite_mail::*;
pub use invite_mail_model::*;
pub use mailer::*;
pub use meeting::*;
pub use occurrence::*;
pub use organizer::*;
pub use organizer_tools::*;
pub use proposal_actions::*;
pub use proposals::*;
pub use respond::*;
pub use scheduling::*;
pub use stored_copy::*;

use ferripost_db::repos::is_message_sender_verified;
use rusqlite::{Connection, OptionalExtension};

use crate::calendar::ics::{
    Component, Property, mailto_address, parse_calendar, read_attendees, read_time,
    recurrence_id_of, split_components,
};
use crate::calendar::tz::format_utc_ics;

pub const MAX_ICS_BYTES: usize = 256 * 1024;
pub const MAX_ATTENDEES: usize = 500;
pub const MAX_SUMMARY: usize = 1000;
pub const MAX_LOCATION: usize = 1000;
pub const MAX_DESCRIPTION: usize = 5000;

/// The result of the sender-verification gate at the iTIP mutation boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationAuth {
    /// Sender domain verified via aligned DMARC/DKIM — auto-apply permitted.
    VerifiedSender,
    /// The user explicitly confirmed this exact action — permitted once.
    UserConfirmed,
    /// Neither verified nor confirmed — the mutation must not be applied.
    Denied,
}

impl MutationAuth {
    pub fn is_allowed(self) -> bool {
        !matches!(self, Self::Denied)
    }
}

/// Opaque proof that an iTIP mutation (stored-copy creation or PARTSTAT
/// update) passed the sender-verification or explicit user-confirmation gate.
///
/// External callers cannot construct this type directly; it can only be
/// obtained from [`authorize_mutation`], structurally preventing unverified
/// callers from invoking [`build_stored_copy`] or [`set_attendee_partstat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutationProof {
    auth: MutationAuth,
}

impl MutationProof {
    pub fn auth(self) -> MutationAuth {
        self.auth
    }
}

/// The user clicked: what follows is their own decision.
pub(super) fn user_confirmed() -> MutationProof {
    MutationProof {
        auth: MutationAuth::UserConfirmed,
    }
}

/// Public mutation boundary: every automatic application of an incoming iTIP
/// message (organizer REQUEST update, attendee REPLY partstat flip) must pass
/// this gate to obtain a [`MutationProof`] BEFORE calling
/// [`build_stored_copy`] or [`set_attendee_partstat`]. Returns
/// `Err(MutationAuth::Denied)` unless the sender domain is verified or the
/// user explicitly confirmed the action.
pub fn authorize_mutation(
    sender_domain_verified: bool,
    user_confirmed: bool,
) -> Result<MutationProof, MutationAuth> {
    if sender_domain_verified {
        Ok(MutationProof {
            auth: MutationAuth::VerifiedSender,
        })
    } else if user_confirmed {
        Ok(MutationProof {
            auth: MutationAuth::UserConfirmed,
        })
    } else {
        Err(MutationAuth::Denied)
    }
}

/// The gate for messages that change an event without a click: the mail comes
/// from the address the change belongs to, and the receiving server
/// authenticated that domain.
pub fn authorize_sender(
    sender: &str,
    expected: &str,
    sender_domain_verified: bool,
) -> Result<MutationProof, MutationAuth> {
    let is_expected = sender.eq_ignore_ascii_case(expected);
    authorize_mutation(sender_domain_verified && is_expected, false)
}

/// Who sent a stored mail. The address alone proves nothing: anyone can write
/// any address into `From`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailSender {
    pub address: Option<String>,
    /// The receiving server authenticated the domain of the address.
    pub verified: bool,
}

impl MailSender {
    pub fn of(db: &Connection, message_id: i64) -> ferripost_db::Result<Self> {
        let address: Option<Option<String>> = db
            .query_row(
                "SELECT lower(trim(from_addr)) FROM messages WHERE id = ?1",
                [message_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(Self {
            address: address.flatten(),
            verified: is_message_sender_verified(db, message_id)?,
        })
    }

    /// Whether the mail names `address` as its sender. It may be forged.
    pub fn claims(&self, address: &str) -> bool {
        self.address
            .as_deref()
            .is_some_and(|sender| sender.eq_ignore_ascii_case(address.trim()))
    }

    /// Whether the mail really comes from `address`.
    pub fn is(&self, address: &str) -> bool {
        self.verified && self.claims(address)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ItipMethod {
    #[default]
    Request,
    Cancel,
    Reply,
    Counter,
    DeclineCounter,
    Add,
    Refresh,
    Publish,
}

impl ItipMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "REQUEST",
            Self::Cancel => "CANCEL",
            Self::Reply => "REPLY",
            Self::Counter => "COUNTER",
            Self::DeclineCounter => "DECLINECOUNTER",
            Self::Add => "ADD",
            Self::Refresh => "REFRESH",
            Self::Publish => "PUBLISH",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "REQUEST" => Some(Self::Request),
            "CANCEL" => Some(Self::Cancel),
            "REPLY" => Some(Self::Reply),
            "COUNTER" => Some(Self::Counter),
            "DECLINECOUNTER" => Some(Self::DeclineCounter),
            "ADD" => Some(Self::Add),
            "REFRESH" => Some(Self::Refresh),
            "PUBLISH" => Some(Self::Publish),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Partstat {
    Accepted,
    Tentative,
    Declined,
    NeedsAction,
}

impl Partstat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "ACCEPTED",
            Self::Tentative => "TENTATIVE",
            Self::Declined => "DECLINED",
            Self::NeedsAction => "NEEDS-ACTION",
        }
    }
}

/// A parsed iTIP message (untrusted input — sizes capped, VALARM/ATTACH
/// stripped on stored copies).
#[derive(Debug, Clone)]
pub struct ItipMessage {
    pub method: ItipMethod,
    pub uid: String,
    pub sequence: i64,
    pub dtstamp: Option<i64>,
    pub organizer: Option<(String, Option<String>)>,
    pub summary: Option<String>,
    pub location: Option<String>,
    pub description: Option<String>,
    pub start_utc: Option<i64>,
    pub end_utc: Option<i64>,
    pub all_day: bool,
    pub start_day: Option<String>,
    pub end_day: Option<String>,
    pub tzid: Option<String>,
    pub rrule: Option<String>,
    pub recurrence_id: Option<String>,
    pub status: Option<String>,
    pub attendees: Vec<crate::calendar::ics::CalendarAttendee>,
    /// Raw ICS (size-capped).
    pub ics: String,
}

fn str_capped(comp: &Component, name: &str, max: usize) -> Option<String> {
    let v = comp.prop_value(name)?;
    let cleaned: String = v.chars().filter(|c| *c != '\0').collect();
    let t = cleaned.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.chars().take(max).collect())
    }
}

/// Like [`str_capped`] for TEXT properties: the text as the user reads it.
fn text_capped(comp: &Component, name: &str, max: usize) -> Option<String> {
    let text = comp.prop_text(name)?.replace('\0', "");
    let text: String = text.trim().chars().take(max).collect();
    (!text.is_empty()).then_some(text)
}

/// The occurrence an exception stands for; `None` for the series itself.
fn component_recurrence_id(comp: &Component) -> Option<String> {
    read_time(comp.prop("RECURRENCE-ID"), None).map(|time| recurrence_id_of(&time))
}

/// Pick the component matching a recurrence-id, else the master.
pub fn pick_component<'a>(
    root: &'a Component,
    recurrence_id: Option<&str>,
) -> Option<&'a Component> {
    let (master, overrides) = split_components(root, "VEVENT");
    if let Some(rid) = recurrence_id {
        for o in &overrides {
            if let Some(info) = read_time(o.prop("RECURRENCE-ID"), None)
                && recurrence_id_of(&info) == rid
            {
                return Some(o);
            }
        }
    }
    master.or_else(|| overrides.first().copied())
}

/// Parse an iTIP object. `method_hint` = method parameter of the MIME part
/// (fallback if the ICS carries no METHOD). Returns `None` if unusable.
pub fn parse_itip(text: &str, method_hint: Option<&str>) -> Option<ItipMessage> {
    if text.len() > MAX_ICS_BYTES {
        return None;
    }
    let root = parse_calendar(text).ok()?;
    let comp = pick_component(&root, None)?;
    let uid = str_capped(comp, "UID", 500)?;
    let raw_method = root
        .prop_value("METHOD")
        .or(method_hint)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let method = ItipMethod::parse(&raw_method)?;
    let times = crate::calendar::ics::event_times(comp, None);
    let organizer = comp.prop("ORGANIZER").and_then(|p| {
        let email = mailto_address(&p.value)?;
        let name = p
            .param("CN")
            .filter(|v| !v.is_empty())
            .map(|v| v.chars().take(200).collect());
        Some((email, name))
    });
    let sequence = comp
        .prop_value("SEQUENCE")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let dtstamp = comp
        .prop("DTSTAMP")
        .and_then(|p| read_time(Some(p), None))
        .map(|t| t.utc_ms);
    let rid = component_recurrence_id(comp);
    let attendees = read_attendees(comp);
    let attendees = if attendees.len() > MAX_ATTENDEES {
        attendees[..MAX_ATTENDEES].to_vec()
    } else {
        attendees
    };
    Some(ItipMessage {
        method,
        uid,
        sequence,
        dtstamp,
        organizer,
        summary: text_capped(comp, "SUMMARY", MAX_SUMMARY),
        location: text_capped(comp, "LOCATION", MAX_LOCATION),
        description: text_capped(comp, "DESCRIPTION", MAX_DESCRIPTION),
        start_utc: times.as_ref().map(|t| t.start.utc_ms),
        end_utc: times.as_ref().map(|t| t.end_utc),
        all_day: times.as_ref().is_some_and(|t| t.start.all_day),
        start_day: times.as_ref().and_then(|t| {
            if t.start.all_day {
                Some(t.start.wall.to_date_string())
            } else {
                None
            }
        }),
        end_day: times.as_ref().and_then(|t| t.end_day.clone()),
        tzid: times.as_ref().and_then(|t| t.start.tzid.clone()),
        rrule: comp
            .prop_value("RRULE")
            .map(|v| v.chars().take(500).collect()),
        recurrence_id: rid,
        status: str_capped(comp, "STATUS", 30).map(|s| s.to_ascii_uppercase()),
        attendees,
        ics: text.to_owned(),
    })
}

/// Positive if `a` is newer than `b` (higher SEQUENCE, tie → later DTSTAMP).
pub fn compare_revision(
    a_seq: i64,
    a_dtstamp: Option<i64>,
    b_seq: i64,
    b_dtstamp: Option<i64>,
) -> i64 {
    if a_seq != b_seq {
        a_seq - b_seq
    } else {
        a_dtstamp.unwrap_or(0) - b_dtstamp.unwrap_or(0)
    }
}

/// The user's ATTENDEE entry (first matching address).
pub fn find_my_attendee<'a>(
    attendees: &'a [crate::calendar::ics::CalendarAttendee],
    my_addresses: &std::collections::HashSet<String>,
) -> Option<&'a crate::calendar::ics::CalendarAttendee> {
    attendees
        .iter()
        .find(|a| my_addresses.contains(&a.email.to_ascii_lowercase()))
}

/// New VCALENDAR root with VERSION/PRODID and optional METHOD.
pub fn new_calendar(method: Option<&str>) -> Component {
    let mut root = Component::new("VCALENDAR");
    root.set_prop("VERSION", "2.0");
    root.set_prop("PRODID", crate::calendar::ics::PRODID);
    if let Some(m) = method {
        root.set_prop("METHOD", m);
    }
    root
}

/// Convert a time property to a portable UTC/date property (no VTIMEZONE).
pub fn portable_time_prop(name: &str, src: Option<&Property>) -> Option<Property> {
    let info = read_time(src, None)?;
    let mut prop = Property::new(name, "");
    if info.all_day {
        prop.set_param("VALUE", "DATE");
        prop.value = format!("{:04}{:02}{:02}", info.wall.y, info.wall.m, info.wall.d);
    } else {
        prop.value = format_utc_ics(info.utc_ms);
    }
    Some(prop)
}

/// The user's PARTSTAT in a stored event.
pub fn my_partstat_in(
    ics: &str,
    mine: &std::collections::HashSet<String>,
    recurrence_id: Option<&str>,
) -> (Option<String>, bool) {
    let Ok(root) = parse_calendar(ics) else {
        return (None, false);
    };
    let comp = pick_component(&root, recurrence_id);
    let Some(comp) = comp else {
        return (None, false);
    };
    let attendees = read_attendees(comp);
    match find_my_attendee(&attendees, mine) {
        Some(me) => (Some(me.partstat.clone()), true),
        None => (None, false),
    }
}

/// Whether the stored event tells the server not to send scheduling messages
/// (SCHEDULE-AGENT=CLIENT or NONE on the ORGANIZER, RFC 6638 §7.1).
pub fn client_schedules(ics: &str) -> bool {
    let Ok(root) = parse_calendar(ics) else {
        return false;
    };
    let (master, overrides) = split_components(&root, "VEVENT");
    let comp = master.or_else(|| overrides.first().copied());
    comp.and_then(|c| c.prop("ORGANIZER"))
        .and_then(|p| p.param("SCHEDULE-AGENT"))
        .is_some_and(|a| !a.eq_ignore_ascii_case("SERVER"))
}

/// All ATTENDEE addresses (lowercase) across all components.
pub fn attendee_addresses(ics: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if let Ok(root) = parse_calendar(ics) {
        for ev in root.children_named("VEVENT") {
            for p in ev.props_named("ATTENDEE") {
                if let Some(e) = mailto_address(&p.value) {
                    out.insert(e);
                }
            }
        }
    }
    out
}

/// Organizer of the resource (lowercase) or `None`.
pub fn organizer_of(ics: &str) -> Option<String> {
    let root = parse_calendar(ics).ok()?;
    let comp = pick_component(&root, None)?;
    comp.prop("ORGANIZER")
        .and_then(|p| mailto_address(&p.value))
}
