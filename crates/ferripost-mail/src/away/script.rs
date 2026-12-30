//! The filter script of an out-of-office reply (Sieve, RFC 5228 and 5230), and
//! a look into the scripts that others wrote.

use chrono::{Days, NaiveDate, NaiveTime, Offset as _, TimeZone};
use serde::{Deserialize, Serialize};

use super::AwayReply;

/// Starts the line that holds the reply for the next time it is edited.
const MARK: &str = "# ferripost-away ";
/// Nobody gets the reply more often than this.
const DAYS_BETWEEN_REPLIES: u32 = 7;

/// What a script of Ferripost does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AwayScript {
    #[serde(flatten)]
    pub reply: AwayReply,
    /// The script that ran before. It goes on running with this one.
    pub rules: Option<String>,
}

/// A string of the filter language.
pub(super) fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// How far the clocks are from UTC when a day begins, such as `+0100`.
fn offset_at_start<Z: TimeZone>(day: NaiveDate, zone: &Z) -> String {
    let midnight = day.and_time(NaiveTime::MIN);
    // Some zones change their clocks at midnight.
    let local = zone.from_local_datetime(&midnight).earliest().or_else(|| {
        let hour_later = midnight + chrono::TimeDelta::hours(1);
        zone.from_local_datetime(&hour_later).earliest()
    });
    let offset = match local {
        Some(local) => local.offset().fix(),
        None => zone.offset_from_utc_datetime(&midnight).fix(),
    };
    let minutes = offset.local_minus_utc() / 60;
    let sign = if minutes < 0 { '-' } else { '+' };
    let minutes = minutes.abs();
    format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
}

impl AwayScript {
    /// The script. `addresses` are those of the account: only mail that names
    /// one of them is answered.
    pub fn render<Z: TimeZone>(
        &self,
        addresses: &[String],
        zone: &Z,
    ) -> serde_json::Result<String> {
        let reply = &self.reply;
        let after = reply.last_day + Days::new(1);
        let addresses: Vec<String> = addresses.iter().map(|address| quote(address)).collect();
        let text = reply.text.replace("\r\n", "\n").replace('\n', "\r\n");
        let include = if self.rules.is_some() {
            ", \"include\""
        } else {
            ""
        };
        // The reply stands first: rules often end with "stop". A mail that is
        // answered is still sorted by the rules.
        let mut script = format!(
            "# Out-of-office reply by Ferripost. Please change it there.\r\n\
             {MARK}{meta}\r\n\
             require [\"vacation\", \"date\", \"relational\"{include}];\r\n\
             if allof (\r\n\
             \x20 currentdate :zone \"{first_zone}\" :value \"ge\" \"date\" \"{first}\",\r\n\
             \x20 currentdate :zone \"{last_zone}\" :value \"lt\" \"date\" \"{after}\",\r\n\
             \x20 not header :contains [\"X-Spam-Flag\", \"X-Spam\"] \"yes\",\r\n\
             \x20 not header :matches \"X-Spam-Status\" \"yes*\"\r\n\
             ) {{\r\n\
             \x20 vacation :days {DAYS_BETWEEN_REPLIES} :subject {subject} :addresses [{addresses}] {text};\r\n\
             }}\r\n",
            meta = serde_json::to_string(self)?,
            first_zone = offset_at_start(reply.first_day, zone),
            first = reply.first_day,
            last_zone = offset_at_start(after, zone),
            subject = quote(&reply.subject),
            addresses = addresses.join(", "),
            text = quote(&text),
        );
        if let Some(rules) = &self.rules {
            script.push_str(&format!(
                "include :personal :optional {};\r\n",
                quote(rules)
            ));
        }
        Ok(script)
    }

    /// Reads a script that [`AwayScript::render`] wrote.
    pub fn parse(script: &str) -> Option<Self> {
        let meta = script.lines().find_map(|line| line.strip_prefix(MARK))?;
        serde_json::from_str(meta).ok()
    }
}

/// Why the reply can't stand beside the rules of another script: a server
/// answers a mail once, and otherwise gives up on all rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clash {
    /// It has an out-of-office reply already.
    Reply,
    /// It sends mails back.
    Reject,
}

#[derive(Debug, PartialEq, Eq)]
enum Word {
    /// A command, a test or a tag, in lower case.
    Name(String),
    Text(String),
    End,
}

/// The words of a script without its comments. A mistake ends the list: the
/// server took the script, so there is none that matters.
fn words(script: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut rest = script;
    while let Some(first) = rest.chars().next() {
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':';
        if first == '#' {
            rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else if first == '"' {
            let mut text = String::new();
            let mut chars = rest[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => text.extend(chars.next()),
                    c => text.push(c),
                }
            }
            rest = chars.as_str();
            words.push(Word::Text(text));
        } else if is_name(first) {
            let end = rest.find(|c| !is_name(c)).unwrap_or(rest.len());
            let name = rest[..end].to_ascii_lowercase();
            rest = &rest[end..];
            if name == "text:" {
                // Runs up to a line with nothing but a dot.
                let mut lines = rest.split_inclusive('\n');
                let mut length = lines.next().map_or(0, str::len);
                for line in lines {
                    length += line.len();
                    if line.trim_end_matches(['\r', '\n']) == "." {
                        break;
                    }
                }
                rest = &rest[length..];
                words.push(Word::Text(String::new()));
            } else {
                words.push(Word::Name(name));
            }
        } else {
            if first == ';' {
                words.push(Word::End);
            }
            rest = &rest[first.len_utf8()..];
        }
    }
    words
}

/// What stands in the way in a script of somebody else, and the names of the
/// user's scripts that it runs in turn.
pub(super) fn look_into(script: &str) -> (Option<Clash>, Vec<String>) {
    let words = words(script);
    let has = |wanted: &str| {
        let mut words = words.iter();
        words.any(|word| matches!(word, Word::Name(name) if name == wanted))
    };
    let clash = if has("vacation") {
        Some(Clash::Reply)
    } else if has("reject") || has("ereject") {
        Some(Clash::Reject)
    } else {
        None
    };
    let mut included = Vec::new();
    for command in words.split(|word| *word == Word::End) {
        let start = command
            .iter()
            .position(|word| matches!(word, Word::Name(name) if name == "include"));
        let Some(start) = start else { continue };
        let command = &command[start..];
        if command.contains(&Word::Name(":global".to_owned())) {
            continue;
        }
        included.extend(command.iter().filter_map(|word| match word {
            Word::Text(name) => Some(name.clone()),
            _ => None,
        }));
    }
    (clash, included)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("day")
    }

    fn away(text: &str) -> AwayScript {
        AwayScript {
            reply: AwayReply {
                first_day: day("2026-12-30"),
                last_day: day("2027-01-05"),
                subject: "Weg \"bald\" zurück".to_owned(),
                text: text.to_owned(),
            },
            rules: Some("so\"go".to_owned()),
        }
    }

    #[test]
    fn a_script_holds_the_reply_and_gives_it_back() {
        let zone = FixedOffset::east_opt(3600).expect("zone");
        // Text that looks like the end of a string, a comment or a command.
        let away = away("Hallo,\n.\n\"; discard; # \\\n${x}\r\nGrüße\u{2028}Ada");
        let script = away
            .render(
                &["ada@x.example".to_owned(), "a\"b@x.example".to_owned()],
                &zone,
            )
            .expect("script");
        assert_eq!(AwayScript::parse(&script), Some(away));
        assert!(script.contains(":zone \"+0100\" :value \"ge\" \"date\" \"2026-12-30\""));
        assert!(script.contains(":zone \"+0100\" :value \"lt\" \"date\" \"2027-01-06\""));
        assert!(script.contains("include :personal :optional \"so\\\"go\";"));
        assert!(script.contains("[\"ada@x.example\", \"a\\\"b@x.example\"]"));
        // Nothing of the text became a command.
        let (clash, included) = look_into(&script);
        assert_eq!(clash, Some(Clash::Reply));
        assert_eq!(included, ["so\"go"]);
        assert!(!words(&script).contains(&Word::Name("discard".to_owned())));
        assert!(!script.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn without_rules_nothing_is_included() {
        let mut away = away("x");
        away.rules = None;
        let script = away.render(&[], &chrono::Utc).expect("script");
        assert!(!script.contains("include"));
        assert!(script.contains("\"+0000\""));
    }

    #[test]
    fn each_day_has_the_offset_of_its_own_season() {
        /// Central European time of 2026, as far as this test needs it.
        #[derive(Clone)]
        struct Berlin;
        impl TimeZone for Berlin {
            type Offset = FixedOffset;
            fn from_offset(_: &FixedOffset) -> Self {
                Self
            }
            fn offset_from_local_date(
                &self,
                _: &NaiveDate,
            ) -> chrono::MappedLocalTime<FixedOffset> {
                chrono::MappedLocalTime::None
            }
            fn offset_from_local_datetime(
                &self,
                local: &chrono::NaiveDateTime,
            ) -> chrono::MappedLocalTime<FixedOffset> {
                chrono::MappedLocalTime::Single(self.offset_from_utc_datetime(local))
            }
            fn offset_from_utc_date(&self, date: &NaiveDate) -> FixedOffset {
                self.offset_from_utc_datetime(&date.and_time(NaiveTime::MIN))
            }
            fn offset_from_utc_datetime(&self, at: &chrono::NaiveDateTime) -> FixedOffset {
                let summer = at.date() > day("2026-03-29") && at.date() <= day("2026-10-25");
                FixedOffset::east_opt(if summer { 7200 } else { 3600 }).expect("zone")
            }
        }
        assert_eq!(offset_at_start(day("2026-10-20"), &Berlin), "+0200");
        assert_eq!(offset_at_start(day("2026-10-26"), &Berlin), "+0100");
        let west = FixedOffset::west_opt(3 * 3600 + 1800).expect("zone");
        assert_eq!(offset_at_start(day("2026-10-26"), &west), "-0330");
    }

    #[test]
    fn only_commands_count_when_looking_for_a_clash() {
        for (script, clash) in [
            (
                "require [\"vacation\"]; # vacation\n/* reject */ keep;",
                None,
            ),
            (
                "fileinto \"vacation\"; addheader \"X\" text:\nvacation\n.\n;",
                None,
            ),
            ("if true { VACATION :days 1 \"weg\"; }", Some(Clash::Reply)),
            (
                "addheader \"X\" text:\r\na\r\n.\r\n; vacation \"x\";",
                Some(Clash::Reply),
            ),
            (
                "if header \"a\" \"b\\\" vacation\" { reject \"no\"; }",
                Some(Clash::Reject),
            ),
            ("ereject \"no\";", Some(Clash::Reject)),
            ("vacation_x \"no\";", None),
        ] {
            assert_eq!(look_into(script).0, clash, "{script}");
        }
        let scripts = "include \"a\"; include :personal :once \"b\"; include :global \"c\"; \
                       if true { include :optional \"d\"; } keep;";
        assert_eq!(look_into(scripts).1, ["a", "b", "d"]);
    }
}
