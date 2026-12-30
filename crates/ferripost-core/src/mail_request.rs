//! Who a mail is meant for and whether it asks for something.
//!
//! Tasks are created only when the account owner is really meant, not for a
//! mailing-list copy addressed to somebody else. Three signals decide:
//!
//! 1. the envelope: is the account address in To, only in CC, or missing,
//! 2. the salutation: whom does the first line address by name,
//! 3. the model's `addressed_to_me` answer.
//!
//! [`task_addressee_verdict`] combines them.

use std::collections::HashSet;
use std::sync::LazyLock;

use icu_normalizer::DecomposingNormalizerBorrowed;
use regex::Regex;

#[allow(clippy::expect_used)]
fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid pattern")
}

/// Invisible characters that can hide text from the user: soft hyphen, CGJ,
/// ALM, Mongolian vowel separator, zero-width/directional marks, bidi
/// embeddings and isolates, word joiner and invisible operators, BOM, the
/// variation selectors supplement and the Unicode tag block ("ASCII
/// smuggling"). Emoji variation selectors (FE00–FE0F) are kept.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}'
        | '\u{FEFF}'
        | '\u{E0000}'..='\u{E007F}'
        | '\u{E0100}'..='\u{E01EF}')
}

/// Removes invisible formatting and control characters. Line breaks and tabs
/// stay, so the structure of the mail survives.
pub fn strip_invisible(text: &str) -> String {
    text.chars()
        .filter(|&c| !is_invisible(c) && (!c.is_control() || matches!(c, '\t' | '\n' | '\r')))
        .collect()
}

// --- Forwarded mail ----------------------------------------------------------

static FORWARD_SUBJECT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^\s*(?:fwd?|wg|wtr)\s*(?:\[\d+\])?\s*:"));
static FORWARD_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:^|\s)(?:>+\s*)?[-–—\s]*(?:anfang der weitergeleiteten nachricht|begin forwarded message|weitergeleitete nachricht|forwarded message)[-–—\s]*\s*:?\s*",
    )
});
static FOR_INFORMATION: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)^(?:fyi|(?:nur\s+)?zur\s+(?:info(?:rmation)?|kenntnis(?:nahme)?))\s*[.!,:;–—-]*$")
});

/// The subject marks a forwarded mail (`Fwd:`, `WG:`, `Wtr:`, …).
pub fn is_forwarded_subject(subject: Option<&str>) -> bool {
    FORWARD_SUBJECT.is_match(subject.unwrap_or(""))
}

/// The text the sender wrote themselves: for a forward, only what stands before
/// the embedded original.
pub fn text_before_forwarded_message(subject: Option<&str>, text: &str) -> String {
    let clean = strip_invisible(text);
    let clean = clean.trim();
    let marker = is_forwarded_subject(subject)
        .then(|| FORWARD_MARKER.find(clean))
        .flatten();
    match marker {
        Some(found) => clean[..found.start()]
            .trim_matches(|c: char| c.is_whitespace() || c == '>')
            .to_owned(),
        None => clean.to_owned(),
    }
}

/// A forward without a request of its own: empty or merely "FYI".
pub fn is_forward_without_request(subject: Option<&str>, text: &str) -> bool {
    if !is_forwarded_subject(subject) {
        return false;
    }
    let own = text_before_forwarded_message(subject, text);
    own.is_empty() || FOR_INFORMATION.is_match(&own)
}

static SECURITY_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(anmeldung|login|sign.?in|verifizier|verification|passwort|password|sicherheits|security alert|2fa|einmal.?code|one.?time.?code)",
    )
});

/// Sign-in and security notices never become tasks, whatever a model says.
pub fn is_security_notification(subject: Option<&str>) -> bool {
    subject.is_some_and(|subject| SECURITY_SUBJECT.is_match(subject))
}

// --- Addressee ---------------------------------------------------------------

/// Where the account address stands in the envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipientPlacement {
    To,
    Cc,
    /// Neither To nor CC: delivered through a list or as a blind copy.
    Absent,
}

/// Whom the first line of a mail addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Salutation {
    Named(Vec<String>),
    Group,
    None,
}

/// May a mail become a task?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddresseeVerdict {
    /// A task may be created automatically.
    Create,
    /// Offer the task, but do not create it.
    Suggest,
    /// The account owner is not meant.
    Nobody,
}

/// The account owner and the envelope of one mail.
#[derive(Clone, Copy, Debug, Default)]
pub struct AddresseeContext<'a> {
    pub account_email: Option<&'a str>,
    /// All addresses the account writes from, in lower case.
    pub own_addresses: &'a [String],
    pub display_name: Option<&'a str>,
    pub account_name: Option<&'a str>,
    pub to_json: Option<&'a str>,
    pub cc_json: Option<&'a str>,
    /// The sender's own text, without a forwarded original.
    pub body: &'a str,
    /// The model's answer; `true` when there is none.
    pub addressed_to_me: bool,
}

fn address_list(json: Option<&str>) -> Option<Vec<String>> {
    let list: Vec<serde_json::Value> = serde_json::from_str(json?).ok()?;
    Some(
        list.iter()
            .filter_map(|entry| entry.get("address")?.as_str())
            .map(|address| address.trim().to_lowercase())
            .filter(|address| !address.is_empty())
            .collect(),
    )
}

/// Where the account, by any of its addresses, stands in the envelope. Without
/// usable data the answer is `To`, so incomplete old rows suppress nothing.
pub fn recipient_placement(
    own_addresses: &[String],
    to_json: Option<&str>,
    cc_json: Option<&str>,
) -> RecipientPlacement {
    let (to, cc) = (address_list(to_json), address_list(cc_json));
    if own_addresses.is_empty() || (to.is_none() && cc.is_none()) {
        return RecipientPlacement::To;
    }
    let contains = |list: Option<Vec<String>>| {
        list.is_some_and(|list| list.iter().any(|address| own_addresses.contains(address)))
    };
    if contains(to) {
        RecipientPlacement::To
    } else if contains(cc) {
        RecipientPlacement::Cc
    } else {
        RecipientPlacement::Absent
    }
}

static GREETING: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^(?:hallo|hall(?:ö|o)chen|hi|hey|hej|huhu|moin(?:\s+moin)?|servus|gr(?:ü|u)(?:ß|ss)\s+(?:dich|euch|gott)|guten\s+(?:morgen|tag|abend)|liebste[rs]?|liebe[rs]?|sehr\s+geehrte[rs]?|werte[rs]?|dear|hello|good\s+(?:morning|afternoon|evening))\b",
    )
});
static GROUP: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^(?:ihr\s+lieben|damen\s+und\s+herren|kolleg\p{L}*(?:\s+und\s+kolleg\p{L}*)?|team\p{L}*|zusammen|alle(?:rseits)?|miteinander|leute|freunde|folks|everyone|everybody|all|guys|ihr|du|sie)\b",
    )
});
static TITLE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)^(?:herrn?|frau|fr(?:ä|a)ulein|dr|prof|mr|mrs|ms|miss|sir|madam)\.?$")
});
static NAME_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\s*(?:,|;|\bund\b|\band\b|&|\+|/)\s*"));
/// Names are capitalized. A wrongly detected foreign name would be a hard no,
/// so anything doubtful stays neutral.
static NAME: LazyLock<Regex> = LazyLock::new(|| regex(r"^\p{Lu}[\p{L}'’-]*$"));

fn clean_name_token(token: &str) -> &str {
    const QUOTES: [char; 7] = ['"', '\'', '„', '“', '”', '«', '»'];
    token
        .trim_start_matches(|c| c == '(' || QUOTES.contains(&c))
        .trim_end_matches(|c| ".,!?:;)".contains(c) || QUOTES.contains(&c))
}

/// Whom does the first line that is not a quote address?
pub fn salutation(body: &str) -> Salutation {
    let line = body
        .lines()
        .map(strip_invisible)
        .map(|line| line.trim().to_owned())
        .find(|line| !line.is_empty() && !line.starts_with('>'))
        .unwrap_or_default();
    let Some(greeting) = GREETING.find(&line) else {
        return Salutation::None;
    };
    let rest = line[greeting.end()..]
        .trim_start_matches(|c: char| c.is_whitespace() || ",!:;–—-".contains(c));
    if GROUP.is_match(rest) {
        return Salutation::Group;
    }
    // "Hallo Tim und Anna," or "Liebe Marie, lieber Tom, hier …": the first
    // part that is not a name starts the sentence.
    let mut names = Vec::new();
    for segment in NAME_SEPARATOR.split(rest) {
        let segment = GREETING.replace(segment, "");
        let tokens: Vec<&str> = segment
            .split_whitespace()
            .map(clean_name_token)
            .filter(|token| !token.is_empty() && !TITLE.is_match(token))
            .collect();
        if tokens.is_empty() {
            continue;
        }
        let is_name =
            |token: &&str| (2..=30).contains(&token.chars().count()) && NAME.is_match(token);
        if tokens.len() > 3 || !tokens.iter().all(is_name) {
            break;
        }
        names.push(tokens.join(" "));
    }
    if names.is_empty() {
        Salutation::None
    } else {
        Salutation::Named(names)
    }
}

/// Lowercase words without accents, so "Jörg Groß" equals "jorg gross".
fn name_tokens(value: &str) -> Vec<String> {
    DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&value.to_lowercase().replace('ß', "ss"))
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.chars().count() >= 2)
        .map(str::to_owned)
        .collect()
}

/// Does one of the names belong to the account owner? Compared with the display
/// name, the account name and the local part of the address.
fn names_match_owner(names: &[String], ctx: &AddresseeContext<'_>) -> bool {
    let local_part = ctx.account_email.and_then(|email| email.split('@').next());
    let mut owner = HashSet::new();
    for value in [ctx.display_name, ctx.account_name, local_part]
        .into_iter()
        .flatten()
    {
        for token in name_tokens(value) {
            let letters: String = token.chars().filter(|c| !c.is_numeric()).collect();
            if letters.chars().count() >= 2 {
                owner.insert(letters);
            }
            owner.insert(token);
        }
    }
    names
        .iter()
        .flat_map(|name| name_tokens(name))
        .any(|token| owner.contains(&token))
}

/// Is the account owner meant?
///
/// - The salutation names the owner: yes, even through a mailing list.
/// - It names only other people: no, even when the owner is in To.
/// - Owner only in CC or not in the envelope: no.
/// - Otherwise the model decides between creating and suggesting.
pub fn task_addressee_verdict(ctx: &AddresseeContext<'_>) -> AddresseeVerdict {
    if let Salutation::Named(names) = salutation(ctx.body) {
        return if names_match_owner(&names, ctx) {
            AddresseeVerdict::Create
        } else {
            AddresseeVerdict::Nobody
        };
    }
    if recipient_placement(ctx.own_addresses, ctx.to_json, ctx.cc_json) != RecipientPlacement::To {
        AddresseeVerdict::Nobody
    } else if ctx.addressed_to_me {
        AddresseeVerdict::Create
    } else {
        AddresseeVerdict::Suggest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(addresses: &[&str]) -> String {
        serde_json::to_string(
            &addresses
                .iter()
                .map(|address| serde_json::json!({ "name": null, "address": address }))
                .collect::<Vec<_>>(),
        )
        .expect("json")
    }

    fn named(names: &[&str]) -> Salutation {
        Salutation::Named(names.iter().map(|name| (*name).to_owned()).collect())
    }

    #[test]
    fn placement_reads_the_envelope() {
        use RecipientPlacement::*;
        let me = ["sales@volt.example", "tim@volt.example"].map(str::to_owned);
        let place = |to: Option<&str>, cc: Option<&str>| recipient_placement(&me, to, cc);
        let own = list(&["a@b.example", "TIM@VOLT.EXAMPLE"]);
        let other = list(&["liste@volt.example"]);
        assert_eq!(place(Some(&own), Some("[]")), To);
        assert_eq!(place(Some(&own), Some(&own)), To);
        assert_eq!(place(Some(&other), Some(&own)), Cc);
        assert_eq!(place(Some(&other), None), Absent);
        let sales = list(&["Sales@volt.example"]);
        assert_eq!(place(Some(&sales), Some(&own)), To, "any own address");
        assert_eq!(place(Some("[]"), None), Absent);
        // Nothing usable: neutral.
        assert_eq!(place(None, None), To);
        assert_eq!(place(Some("no json"), Some("neither")), To);
        assert_eq!(recipient_placement(&[], Some(&other), None), To);
    }

    #[test]
    fn salutations_name_people_groups_or_nobody() {
        for (body, expected) in [
            ("Hallo Jannik,\nanbei die Plakate.", named(&["Jannik"])),
            (
                "Hallo Jonas und Anna,\nwie besprochen.",
                named(&["Jonas", "Anna"]),
            ),
            (
                "Liebe Marie, lieber Tom,\nhier der Plan.",
                named(&["Marie", "Tom"]),
            ),
            ("Hallo Jörg,", named(&["Jörg"])),
            ("Liebe Ann-Kathrin,", named(&["Ann-Kathrin"])),
            ("Guten Tag Lena Hartmann,", named(&["Lena Hartmann"])),
            ("Sehr geehrte Frau Dr. Hartmann,\n…", named(&["Hartmann"])),
            (
                "Hallo Jannik, anbei die Infos zum Sponsor.",
                named(&["Jannik"]),
            ),
            (
                "> Hallo Jonas,\n> alt\nHallo Marie,\ndanke!",
                named(&["Marie"]),
            ),
            ("Hallo zusammen,", Salutation::Group),
            ("Moin allerseits,", Salutation::Group),
            ("Hallo Team,", Salutation::Group),
            ("Dear all,", Salutation::Group),
            ("Sehr geehrte Damen und Herren,", Salutation::Group),
            ("Liebe Kolleginnen und Kollegen,", Salutation::Group),
            ("anbei der Bericht zum Quartal.", Salutation::None),
            ("Hallo,\nkurze Frage:", Salutation::None),
            ("", Salutation::None),
            ("Hallo erstmal vielen Dank für alles", Salutation::None),
        ] {
            assert_eq!(salutation(body), expected, "{body}");
        }
    }

    #[test]
    fn owner_names_match_across_case_accents_and_digits() {
        let owner = |name: &'static str, email: &'static str| AddresseeContext {
            display_name: Some(name),
            account_email: Some(email),
            ..AddresseeContext::default()
        };
        let matches = |name: &str, ctx| names_match_owner(&[name.to_owned()], &ctx);
        assert!(matches("Lena", owner("Lena Hartmann", "")));
        assert!(!matches("Jannik", owner("Lena Hartmann", "")));
        assert!(matches(
            "Hartmann",
            owner("", "lena.hartmann12@example.org")
        ));
        assert!(matches("JÖRG", owner("Jörg Groß", "")));
        assert!(matches("Gross", owner("Jörg Groß", "")));
        assert!(matches("Kathrin", owner("Ann-Kathrin Meyer", "")));
        assert!(!matches("Lena", AddresseeContext::default()));
    }

    #[test]
    fn the_verdict_combines_salutation_envelope_and_model() {
        use AddresseeVerdict::*;
        let me = list(&["lena.hartmann@example.org"]);
        let club = list(&["verteiler@verein.example"]);
        let own = ["lena.hartmann@example.org".to_owned()];
        let verdict = |to: &str, cc: Option<&str>, body: &str, addressed_to_me: bool| {
            task_addressee_verdict(&AddresseeContext {
                account_email: Some("lena.hartmann@example.org"),
                own_addresses: &own,
                display_name: Some("Lena Hartmann"),
                account_name: Some("Hotmail"),
                to_json: Some(to),
                cc_json: cc,
                body,
                addressed_to_me,
            })
        };
        assert_eq!(verdict(&club, None, "Hallo Jannik,\nPlakate", true), Nobody);
        assert_eq!(verdict(&club, None, "Hallo Lena,\nPlakate?", true), Create);
        assert_eq!(verdict(&me, None, "Hallo Jannik,\nPlakate", true), Nobody);
        assert_eq!(verdict(&me, None, "Hallo zusammen,\nbitte", true), Create);
        assert_eq!(verdict(&club, None, "Hallo zusammen,\nbitte", true), Nobody);
        assert_eq!(verdict(&club, Some(&me), "Bitte freigeben.", true), Nobody);
        assert_eq!(verdict(&me, None, "Bitte freigeben.", true), Create);
        assert_eq!(verdict(&me, None, "Bitte freigeben.", false), Suggest);
    }

    #[test]
    fn forwards_only_count_with_their_own_text() {
        assert!(is_forwarded_subject(Some("Fwd: Rechnung")));
        assert!(is_forwarded_subject(Some("WG: Info")));
        assert!(!is_forwarded_subject(Some("Re: Treffen")));
        assert!(!is_forwarded_subject(None));
        let forward = "Schau mal.\n\n---------- Weitergeleitete Nachricht ----------\nVon: x";
        assert_eq!(
            text_before_forwarded_message(Some("Fwd: x"), forward),
            "Schau mal."
        );
        for text in ["FYI", "Zur Kenntnis", ""] {
            assert!(is_forward_without_request(Some("Fwd: x"), text));
        }
        assert!(!is_forward_without_request(Some("Fwd: x"), forward));
        assert!(!is_forward_without_request(Some("Re: x"), "FYI"));
    }

    #[test]
    fn security_notices_are_recognized() {
        assert!(is_security_notification(Some("Neue Anmeldung bei Dienst")));
        assert!(is_security_notification(Some("Your one-time code")));
        assert!(!is_security_notification(Some("Angebot bis Freitag")));
        assert!(!is_security_notification(None));
    }
}
