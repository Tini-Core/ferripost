//! Conference links and Jitsi room names.

use url::Url;

use crate::AppError;

/// Online-meeting provider behind a link.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConferenceProvider {
    Teams,
    Zoom,
    Meet,
    Jitsi,
    Webex,
    Whereby,
    Goto,
    Skype,
    BigBlueButton,
    /// A host the user configured: their Jitsi server or a personal room.
    Own,
}

impl ConferenceProvider {
    /// Display name; `None` for user-configured hosts.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Teams => Some("Teams"),
            Self::Zoom => Some("Zoom"),
            Self::Meet => Some("Google Meet"),
            Self::Jitsi => Some("Jitsi"),
            Self::Webex => Some("Webex"),
            Self::Whereby => Some("Whereby"),
            Self::Goto => Some("GoTo"),
            Self::Skype => Some("Skype"),
            Self::BigBlueButton => Some("BigBlueButton"),
            Self::Own => None,
        }
    }
}

/// Where in an event the meeting address was found.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConferenceSource {
    Conference,
    Vendor,
    Location,
    Url,
    Description,
}

/// A meeting address found in an event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConferenceLink {
    pub url: String,
    /// `None`: an https address marked as the meeting, but not on a known
    /// service (no Join button).
    pub provider: Option<ConferenceProvider>,
    pub source: ConferenceSource,
}

/// The places an event can carry a meeting address, as plain values.
#[derive(Clone, Debug, Default)]
pub struct ConferenceFields {
    /// CONFERENCE property values (RFC 7986).
    pub conference: Vec<String>,
    /// X-MICROSOFT-SKYPETEAMSMEETINGURL, X-MICROSOFT-ONLINEMEETINGEXTERNALLINK,
    /// X-GOOGLE-CONFERENCE.
    pub vendor: Vec<String>,
    pub location: Option<String>,
    pub url: Option<String>,
    pub description: Option<String>,
}

/// Vendor iCalendar properties that can carry a meeting address.
pub const VENDOR_CONFERENCE_PROPS: [&str; 3] = [
    "x-microsoft-skypeteamsmeetingurl",
    "x-microsoft-onlinemeetingexternallink",
    "x-google-conference",
];

/// Match the host and its subdomains. Supply self-hosted BigBlueButton servers
/// via `own_hosts`.
static CONFERENCE_HOSTS: &[(&str, ConferenceProvider)] = &[
    ("teams.microsoft.com", ConferenceProvider::Teams),
    ("teams.live.com", ConferenceProvider::Teams),
    ("zoom.us", ConferenceProvider::Zoom),
    ("zoom.com", ConferenceProvider::Zoom),
    ("zoomgov.com", ConferenceProvider::Zoom),
    ("meet.google.com", ConferenceProvider::Meet),
    ("meet.jit.si", ConferenceProvider::Jitsi),
    ("8x8.vc", ConferenceProvider::Jitsi),
    ("webex.com", ConferenceProvider::Webex),
    ("whereby.com", ConferenceProvider::Whereby),
    ("gotomeeting.com", ConferenceProvider::Goto),
    ("meet.goto.com", ConferenceProvider::Goto),
    ("join.skype.com", ConferenceProvider::Skype),
    ("bigbluebutton.org", ConferenceProvider::BigBlueButton),
];

const MAX_URL_LENGTH: usize = 2000;

/// The address as a normalised https URL, or `None` for anything else.
pub fn https_address(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty()
        || text.chars().count() > MAX_URL_LENGTH
        || text.chars().any(char::is_whitespace)
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.to_string())
}

/// Host name of an https address, lowercased, without a trailing dot.
fn address_host(address: &str) -> Option<String> {
    let host = Url::parse(address).ok()?.host_str()?.to_lowercase();
    Some(host.strip_suffix('.').unwrap_or(&host).to_owned())
}

fn matches_host(host: &str, known: &str) -> bool {
    host == known || host.ends_with(&format!(".{known}"))
}

/// Meeting service behind an https address, or `None`. `own_hosts` are host
/// names from the user's settings (Jitsi server, personal rooms); they match
/// exactly.
pub fn conference_provider(url: &str, own_hosts: &[String]) -> Option<ConferenceProvider> {
    let address = https_address(Some(url))?;
    let host = address_host(&address)?;
    for (known, provider) in CONFERENCE_HOSTS {
        if matches_host(&host, known) {
            return Some(*provider);
        }
    }
    if own_hosts.iter().any(|h| h.to_lowercase() == host) {
        return Some(ConferenceProvider::Own);
    }
    None
}

/// Host name of an https address from the settings, for `own_hosts`.
pub fn host_of_address(value: Option<&str>) -> Option<String> {
    address_host(&https_address(value)?)
}

static URL_IN_TEXT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"(?i)https://[^\s<>"'()\[\]{}\\^`|]+"#).expect("valid URL regex")
});

/// https addresses in free text, without trailing punctuation.
fn urls_in(text: Option<&str>) -> Vec<String> {
    let Some(text) = text else {
        return Vec::new();
    };
    URL_IN_TEXT
        .find_iter(text)
        .filter_map(|m| {
            let trimmed = m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?']);
            https_address(Some(trimmed))
        })
        .collect()
}

/// The meeting address of an event. Fields that mark an address as the
/// meeting (CONFERENCE, vendor properties) win, even on an unknown host; in
/// free text only addresses of known services count, so an ordinary link in
/// the notes never becomes a meeting.
pub fn extract_conference_link(
    fields: &ConferenceFields,
    own_hosts: &[String],
) -> Option<ConferenceLink> {
    let marked: [(ConferenceSource, &Vec<String>); 2] = [
        (ConferenceSource::Conference, &fields.conference),
        (ConferenceSource::Vendor, &fields.vendor),
    ];
    let mut unknown: Option<ConferenceLink> = None;
    for (source, values) in marked {
        for value in values {
            let Some(url) = https_address(Some(value)) else {
                continue;
            };
            let provider = conference_provider(&url, own_hosts);
            if provider.is_some() {
                return Some(ConferenceLink {
                    url,
                    provider,
                    source,
                });
            }
            if unknown.is_none() {
                unknown = Some(ConferenceLink {
                    url,
                    provider: None,
                    source,
                });
            }
        }
    }
    if unknown.is_some() {
        return unknown;
    }
    let free: [(ConferenceSource, Option<&str>); 3] = [
        (ConferenceSource::Location, fields.location.as_deref()),
        (ConferenceSource::Url, fields.url.as_deref()),
        (ConferenceSource::Description, fields.description.as_deref()),
    ];
    for (source, text) in free {
        for url in urls_in(text) {
            let provider = conference_provider(&url, own_hosts);
            if provider.is_some() {
                return Some(ConferenceLink {
                    url,
                    provider,
                    source,
                });
            }
        }
    }
    None
}

// --- Writing ---------------------------------------------------------------

const DESCRIPTION_LABEL: &str = "Video call";

/// LOCATION and DESCRIPTION as Ferripost writes them for an event with a meeting
/// address: the room first, then the address; the address on its own last
/// line of the notes.
pub fn with_conference_text(
    location: Option<&str>,
    description: Option<&str>,
    url: &str,
) -> (String, String) {
    let room = location.map(str::trim).unwrap_or_default();
    let notes = description.map(str::trim).unwrap_or_default();
    let line = format!("{DESCRIPTION_LABEL}: {url}");
    let location = if room.is_empty() {
        url.to_owned()
    } else {
        format!("{room}, {url}")
    };
    let description = if notes.is_empty() {
        line
    } else {
        format!("{notes}\n\n{line}")
    };
    (location, description)
}

/// Inverse of [`with_conference_text`]: the room and the notes as the user
/// typed them.
pub fn without_conference_text(
    location: Option<&str>,
    description: Option<&str>,
    url: &str,
) -> (Option<String>, Option<String>) {
    let mut room = location.map(str::trim).unwrap_or_default().to_owned();
    if room == url {
        room.clear();
    } else if let Some(stripped) = room.strip_suffix(&format!(", {url}")) {
        room = stripped.trim_end().to_owned();
    }
    let mut notes = description.map(str::trim).unwrap_or_default().to_owned();
    let line = format!("{DESCRIPTION_LABEL}: {url}");
    if notes == line {
        notes.clear();
    } else if let Some(stripped) = notes.strip_suffix(&format!("\n\n{line}")) {
        notes = stripped.trim_end().to_owned();
    }
    (
        (!room.is_empty()).then_some(room),
        (!notes.is_empty()).then_some(notes),
    )
}

// --- Jitsi room names ------------------------------------------------------

const JITSI_WORDS: [&str; 32] = [
    "Amber", "Birch", "Cedar", "Coral", "Dawn", "Ember", "Fern", "Frost", "Harbour", "Hazel",
    "Heron", "Iris", "Juniper", "Lark", "Linden", "Maple", "Meadow", "Mist", "Moss", "North",
    "Oak", "Ferris", "Pebble", "Pine", "Quiet", "Rain", "Reed", "River", "Sage", "Stone", "Tide",
    "Willow",
];

/// 32 symbols, without look-alikes.
const JITSI_ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// Room name for a new Jitsi meeting from 18 random bytes (144 bits): three
/// words for the eye and 26 characters that carry 130 of those bits, so the
/// name cannot be guessed. The caller supplies the bytes from a
/// cryptographic source.
pub fn jitsi_room_name(random: &[u8]) -> Result<String, AppError> {
    if random.len() < 18 {
        return Err(AppError::InvalidInput);
    }
    let bytes = &random[..18];
    let mut words = String::new();
    for byte in bytes.iter().take(3) {
        words.push_str(JITSI_WORDS[*byte as usize % JITSI_WORDS.len()]);
    }
    // 26 five-bit groups, least significant bits first, of the 144-bit
    // big-endian number (the original implementation uses BigInt for this).
    let mut suffix = String::with_capacity(26);
    for group in 0..26u32 {
        let mut value = 0u32;
        for bit_in_group in 0..5u32 {
            let bit = group * 5 + bit_in_group;
            let byte = bytes[17 - (bit / 8) as usize];
            value |= u32::from((byte >> (bit % 8)) & 1) << bit_in_group;
        }
        suffix.push(JITSI_ALPHABET[value as usize] as char);
    }
    Ok(format!("{words}-{suffix}"))
}

/// Address of a new meeting on the user's Jitsi server; `None` if the server
/// is not an https address.
pub fn jitsi_meeting_url(server: &str, random: &[u8]) -> Option<String> {
    let base = https_address(Some(server))?;
    let room = jitsi_room_name(random).ok()?;
    let base = if base.ends_with('/') {
        base
    } else {
        format!("{base}/")
    };
    Some(Url::parse(&format!("{base}{room}")).ok()?.to_string())
}

// --- Rooms from the settings ------------------------------------------------

/// A personal meeting room from the `meetings.rooms` setting.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MeetingRoom {
    pub name: String,
    pub url: String,
}

pub const MAX_MEETING_ROOMS: usize = 10;
const MAX_ROOM_NAME: usize = 80;
const MAX_ROOMS_JSON_BYTES: usize = 30_000;

/// The setting `meetings.rooms` as a list; `None` when the value is not a
/// valid list.
pub fn parse_meeting_rooms(raw: Option<&str>) -> Option<Vec<MeetingRoom>> {
    let Some(raw) = raw else {
        return Some(Vec::new());
    };
    if raw.is_empty() {
        return Some(Vec::new());
    }
    if raw.len() > MAX_ROOMS_JSON_BYTES {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    let items = parsed.as_array()?;
    if items.len() > MAX_MEETING_ROOMS {
        return None;
    }
    let mut rooms = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object()?;
        let name = object.get("name")?.as_str()?;
        let url = object.get("url")?.as_str()?;
        let clean = name.trim();
        if clean.is_empty() || clean.chars().count() > MAX_ROOM_NAME {
            return None;
        }
        if https_address(Some(url)).as_deref() != Some(url) {
            return None;
        }
        rooms.push(MeetingRoom {
            name: clean.to_owned(),
            url: url.to_owned(),
        });
    }
    Some(rooms)
}

/// Host names the user set up themselves (Jitsi server, rooms): their links
/// get a Join button. Insertion order is preserved (Jitsi server first).
pub fn own_meeting_hosts(jitsi_server: Option<&str>, rooms: Option<&str>) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    let mut push = |host: Option<String>| {
        if let Some(host) = host
            && !hosts.contains(&host)
        {
            hosts.push(host);
        }
    };
    push(host_of_address(jitsi_server));
    for room in parse_meeting_rooms(rooms).unwrap_or_default() {
        push(host_of_address(Some(&room.url)));
    }
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_addresses_are_normalised_and_restricted() {
        assert_eq!(
            https_address(Some("  https://meet.jit.si/room  ")).as_deref(),
            Some("https://meet.jit.si/room")
        );
        assert_eq!(
            https_address(Some("https://example.com")).as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(https_address(Some("http://example.com")), None);
        assert_eq!(https_address(Some("https://user@example.com/")), None);
        assert_eq!(https_address(Some("https://example.com/a b")), None);
        assert_eq!(https_address(Some("")), None);
        assert_eq!(https_address(None), None);
    }

    #[test]
    fn conference_detection_prefers_marked_fields() {
        let fields = ConferenceFields {
            conference: vec!["https://meet.jit.si/FerripostSync".to_owned()],
            vendor: vec![],
            location: Some("Room 1".to_owned()),
            url: None,
            description: Some("See https://zoom.us/j/123".to_owned()),
        };
        let link = extract_conference_link(&fields, &[]).expect("link found");
        assert_eq!(link.provider, Some(ConferenceProvider::Jitsi));
        assert_eq!(link.source, ConferenceSource::Conference);

        // Unknown host in a marked field still wins over free text.
        let fields = ConferenceFields {
            conference: vec!["https://calls.example.com/abc".to_owned()],
            vendor: vec![],
            location: None,
            url: None,
            description: Some("https://meet.google.com/abc-defg-hij".to_owned()),
        };
        let link = extract_conference_link(&fields, &[]).expect("link found");
        assert_eq!(link.provider, None);
        assert_eq!(link.source, ConferenceSource::Conference);

        // Free text only counts known services.
        let fields = ConferenceFields {
            conference: vec![],
            vendor: vec![],
            location: None,
            url: None,
            description: Some("Notes https://example.com/page, more".to_owned()),
        };
        assert_eq!(extract_conference_link(&fields, &[]), None);

        // Own hosts get a Join button.
        let own = vec!["calls.example.com".to_owned()];
        let fields = ConferenceFields {
            conference: vec![],
            vendor: vec![],
            location: Some("https://calls.example.com/abc".to_owned()),
            url: None,
            description: None,
        };
        let link = extract_conference_link(&fields, &own).expect("link found");
        assert_eq!(link.provider, Some(ConferenceProvider::Own));
        assert_eq!(link.source, ConferenceSource::Location);

        // Subdomains of known hosts match; https only.
        assert_eq!(
            conference_provider("https://eu.zoom.us/j/1", &[]),
            Some(ConferenceProvider::Zoom)
        );
        assert_eq!(conference_provider("http://zoom.us/j/1", &[]), None);
        assert_eq!(
            conference_provider("https://bigbluebutton.org/bbb", &[]),
            Some(ConferenceProvider::BigBlueButton)
        );
    }

    #[test]
    fn conference_text_round_trips() {
        let url = "https://meet.jit.si/FerripostSync";
        let (location, description) =
            with_conference_text(Some("Room 1"), Some("Bring laptop"), url);
        assert_eq!(location, format!("Room 1, {url}"));
        assert_eq!(description, format!("Bring laptop\n\nVideo call: {url}"));
        let (room, notes) = without_conference_text(Some(&location), Some(&description), url);
        assert_eq!(room.as_deref(), Some("Room 1"));
        assert_eq!(notes.as_deref(), Some("Bring laptop"));

        let (location, description) = with_conference_text(None, None, url);
        assert_eq!(location, url);
        assert_eq!(description, format!("Video call: {url}"));
        let (room, notes) = without_conference_text(Some(&location), Some(&description), url);
        assert_eq!(room, None);
        assert_eq!(notes, None);
    }

    #[test]
    fn jitsi_room_names_are_deterministic_and_bounded() {
        assert!(jitsi_room_name(&[0u8; 17]).is_err());
        let random: Vec<u8> = (0..18).collect();
        let name = jitsi_room_name(&random).expect("18 bytes");
        // Three words from the first three bytes, then 26 alphabet characters.
        let (words, suffix) = name.split_once('-').expect("dash separator");
        assert_eq!(words, "AmberBirchCedar");
        assert_eq!(suffix.len(), 26);
        assert!(suffix.chars().all(|c| JITSI_ALPHABET.contains(&(c as u8))));
        assert_eq!(name, jitsi_room_name(&random).expect("deterministic"));

        let url = jitsi_meeting_url("https://meet.example.org/jitsi", &random).expect("url");
        assert_eq!(url, format!("https://meet.example.org/jitsi/{name}"));
        assert_eq!(jitsi_meeting_url("http://meet.example.org", &random), None);
    }

    #[test]
    fn meeting_rooms_validation() {
        assert_eq!(parse_meeting_rooms(None), Some(vec![]));
        assert_eq!(parse_meeting_rooms(Some("")), Some(vec![]));
        assert_eq!(parse_meeting_rooms(Some("not json")), None);
        assert_eq!(parse_meeting_rooms(Some("{}")), None);
        assert_eq!(
            parse_meeting_rooms(Some(
                r#"[{"name":"Standup","url":"https://meet.jit.si/x"}]"#
            )),
            Some(vec![MeetingRoom {
                name: "Standup".to_owned(),
                url: "https://meet.jit.si/x".to_owned()
            }])
        );
        // URL must already be the normalised https form.
        assert_eq!(
            parse_meeting_rooms(Some(r#"[{"name":"Standup","url":"http://meet.jit.si/x"}]"#)),
            None
        );
        assert_eq!(
            parse_meeting_rooms(Some(r#"[{"name":"  ","url":"https://meet.jit.si/x"}]"#)),
            None
        );
        let too_many = [r#"{"name":"n","url":"https://meet.jit.si/x"}"#; 11].join(",");
        assert_eq!(parse_meeting_rooms(Some(&format!("[{too_many}]"))), None);

        let hosts = own_meeting_hosts(
            Some("https://meet.example.org"),
            Some(r#"[{"name":"Standup","url":"https://rooms.example.org/x"}]"#),
        );
        assert_eq!(hosts, vec!["meet.example.org", "rooms.example.org"]);
    }
}
