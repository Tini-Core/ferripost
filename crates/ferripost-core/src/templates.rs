//! Placeholders in text templates, such as `{first name}`.
//!
//! They are found in the plain text, so a gap survives a saved draft, undo and
//! paste. A value that is not certain stays a gap, because a wrong name is
//! worse than one the user types.

use std::ops::Range;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

use crate::i18n::format_long_date;
use crate::{Language, company_of};

/// A placeholder that Ferripost can fill in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TemplateField {
    FirstName,
    LastName,
    FullName,
    /// The date of today, written in this language.
    Date(Language),
}

impl TemplateField {
    /// What stands between the braces. Both languages always work, so that a
    /// template goes on working after a change of the language.
    fn parse(label: &str) -> Option<Self> {
        let plain: String = label
            .chars()
            .filter(|c| !matches!(c, ' ' | '-' | '_'))
            .flat_map(char::to_lowercase)
            .collect();
        Some(match plain.as_str() {
            "firstname" | "givenname" | "vorname" => Self::FirstName,
            "lastname" | "surname" | "familyname" | "nachname" | "familienname" => Self::LastName,
            "name" | "fullname" | "vollername" | "vollständigername" => Self::FullName,
            "date" | "today" => Self::Date(Language::En),
            "datum" | "heute" => Self::Date(Language::De),
            _ => return None,
        })
    }
}

/// One `{…}` in a text.
#[derive(Clone, Eq, PartialEq)]
pub struct Placeholder {
    /// Where it stands, braces included, in characters.
    pub range: Range<usize>,
    /// The text between the braces.
    pub label: String,
    /// `None` for one that only the user can fill in.
    pub field: Option<TemplateField>,
}

/// Every placeholder of a text, in order.
pub fn placeholders(text: &str) -> Vec<Placeholder> {
    static BRACES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\{ ?(\p{L}[\p{L}\p{M}\p{N} _./?'’&,()-]{0,59})\}").expect("valid regex")
    });
    let mut found = Vec::new();
    let (mut bytes, mut chars) = (0, 0);
    for capture in BRACES.captures_iter(text) {
        let (Some(whole), Some(label)) = (capture.get(0), capture.get(1)) else {
            continue;
        };
        let start = chars + text[bytes..whole.start()].chars().count();
        let end = start + whole.as_str().chars().count();
        (bytes, chars) = (whole.end(), end);
        let label = label.as_str().trim_end();
        found.push(Placeholder {
            range: start..end,
            label: label.to_owned(),
            field: TemplateField::parse(label),
        });
    }
    found
}

/// The name of a person. A part that is not certain is `None`.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct PersonName {
    pub first: Option<String>,
    pub last: Option<String>,
    pub full: Option<String>,
}

const TITLES: &[&str] = &[
    "dr", "prof", "mr", "mrs", "ms", "mx", "herr", "frau", "hr", "fr", "dipl", "ing", "med", "jur",
    "phil", "rer", "nat", "mag", "msc", "bsc", "mba", "ph.d", "phd", "ma", "ba",
];

/// Words in front of a last name that belong to it.
const PARTICLES: &[&str] = &[
    "von", "vom", "van", "de", "del", "della", "di", "da", "der", "den", "dem", "zu", "zum", "zur",
    "la", "le", "ter", "ten", "el", "al", "bin", "ibn", "dos", "du",
];

/// Words that no person is called.
const NOT_A_PERSON: &[&str] = &[
    "gmbh",
    "mbh",
    "ag",
    "kg",
    "kgaa",
    "ug",
    "ohg",
    "gbr",
    "ev",
    "e.v",
    "inc",
    "ltd",
    "llc",
    "llp",
    "corp",
    "plc",
    "sarl",
    "co",
    "team",
    "support",
    "service",
    "services",
    "kundenservice",
    "info",
    "office",
    "newsletter",
    "sales",
    "vertrieb",
    "einkauf",
    "buchhaltung",
    "accounting",
    "billing",
    "helpdesk",
    "sekretariat",
    "verwaltung",
    "empfang",
    "redaktion",
    "praxis",
    "kanzlei",
    "verlag",
    "verein",
    "agentur",
    "agency",
    "hotel",
    "shop",
    "store",
    "group",
    "gruppe",
    "noreply",
    "bank",
    "department",
    "abteilung",
    "admin",
    "kontakt",
    "contact",
    "marketing",
    "personal",
    "hr",
    "and",
    "und",
    "customer",
    "company",
    "the",
    "universität",
    "university",
    "hochschule",
    "stadt",
    "amt",
];

/// Reads a display name as it stands in a mail. `None` when it is a company, a
/// shared mailbox or only an address.
pub fn person_name(display: &str, address: &str) -> Option<PersonName> {
    static ASIDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\([^)]*\)|\[[^\]]*\]|\s[|/–—-]\s.*$|(?i:\s(via|@)\s.*$)|[|/].*$")
            .expect("valid regex")
    });
    let text = ASIDE.replace_all(display, " ");
    let text = text.trim_matches(|c: char| c.is_whitespace() || "\"'“”„".contains(c));
    if text.contains('@') || text.chars().any(|c| c.is_numeric()) {
        return None;
    }
    let plain = |word: &str| word.trim_matches(['.', ',']).to_lowercase();
    let is_title = |word: &&str| TITLES.contains(&plain(word).as_str()) || word.contains(".-");
    let words_of = |part: &str| -> Vec<String> {
        let words = part.split_whitespace().skip_while(is_title);
        words.map(str::to_owned).collect()
    };

    // "Weber, Clara", and "Clara Weber, MBA".
    let (mut words, comma) = match text.split_once(',') {
        Some((before, after)) => {
            let given = words_of(after);
            if given.is_empty() {
                (words_of(before), None)
            } else {
                (given, Some(words_of(before)))
            }
        }
        None => (words_of(text), None),
    };
    if words.iter().any(|word| word.contains(',')) {
        return None;
    }
    while words.len() > 1 && words.last().is_some_and(|word| is_title(&word.as_str())) {
        words.pop();
    }
    let all: Vec<String> = words
        .iter()
        .chain(comma.iter().flatten())
        .cloned()
        .collect();
    let is_person = !all.is_empty()
        && all.len() <= 6
        && all.iter().all(|word| {
            word.chars().any(char::is_alphabetic)
                && word
                    .chars()
                    .all(|c| c.is_alphabetic() || ".-'’".contains(c))
                && !NOT_A_PERSON.contains(&plain(word).as_str())
        })
        && !names_the_company(&all, address);
    if !is_person {
        return None;
    }

    let is_shouted = |word: &String| {
        word.chars().filter(|c| c.is_alphabetic()).count() > 1
            && !word.chars().any(char::is_lowercase)
    };
    let (first, last) = if let Some(last) = comma {
        (
            words.first().cloned(),
            Some(last.join(" ")).filter(|l| !l.is_empty()),
        )
    } else if words.len() > 1 && is_shouted(&words[0]) && !words.iter().skip(1).any(is_shouted) {
        // "WEBER Clara"
        (words.get(1).cloned(), words.first().cloned())
    } else {
        let is_initial = |word: &String| word.chars().filter(|c| c.is_alphabetic()).count() == 1;
        let rest: Vec<&String> = words.iter().skip(1).filter(|w| !is_initial(w)).collect();
        let is_particle = |word: &&String| PARTICLES.contains(&plain(word).as_str());
        // "Ana García López" may have two last names or two first names.
        let last = match rest.iter().position(is_particle) {
            Some(at) if at + 1 < rest.len() => Some(&rest[at..]),
            _ if rest.len() == 1 => Some(&rest[..]),
            _ => None,
        };
        let last = last.map(|l| l.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(" "));
        (words.first().cloned(), last)
    };
    // An initial is no name to greet somebody with.
    let first = first.filter(|word| word.chars().filter(|c| c.is_alphabetic()).count() > 1);
    let full = first.as_ref().map(|first| match &last {
        Some(last) => format!("{first} {last}"),
        None => words.join(" "),
    });
    Some(PersonName {
        first: first.map(|word| as_written(&word)),
        last: last.map(|word| as_written(&word)),
        full: full.map(|word| as_written(&word)),
    })
}

/// `Linden Verlag` of info@linden.example, but not `Clara Linden` of
/// clara.linden@linden.example.
fn names_the_company(words: &[String], address: &str) -> bool {
    let address = address.to_lowercase();
    let Some((mailbox, _)) = address.rsplit_once('@') else {
        return false;
    };
    let company = company_of(&address).unwrap_or_default();
    let company = company.split('.').next().unwrap_or_default();
    let words: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    words
        .iter()
        .any(|word| word.len() > 2 && company.contains(word.as_str()))
        && !words
            .iter()
            .any(|word| word.len() > 2 && mailbox.contains(word.as_str()))
}

/// Gives a name that was typed in one case its capitals: `clara weber`.
fn as_written(name: &str) -> String {
    let lower = !name.chars().any(char::is_uppercase);
    let upper = !name.chars().any(char::is_lowercase);
    if !lower && !upper {
        return name.to_owned();
    }
    let mut starts = true;
    name.chars()
        .flat_map(|c| {
            let letter: Vec<char> = if starts {
                c.to_uppercase().collect()
            } else {
                c.to_lowercase().collect()
            };
            starts = !c.is_alphabetic();
            letter
        })
        .collect()
}

/// What Ferripost knows when it fills in a template.
#[derive(Clone)]
pub struct TemplateValues {
    /// The one person the mail goes to.
    pub person: Option<PersonName>,
    pub today: NaiveDate,
}

impl TemplateValues {
    pub fn value(&self, field: TemplateField) -> Option<String> {
        let person = self.person.as_ref();
        match field {
            TemplateField::FirstName => person?.first.clone(),
            TemplateField::LastName => person?.last.clone(),
            TemplateField::FullName => person?.full.clone(),
            TemplateField::Date(language) => Some(format_long_date(language, self.today)),
        }
    }

    /// The placeholders of `text` that have a value, and the value.
    pub fn known(&self, text: &str) -> Vec<(Range<usize>, String)> {
        placeholders(text)
            .into_iter()
            .filter_map(|found| Some((found.range, self.value(found.field?)?)))
            .collect()
    }

    /// `text` with every known value filled in.
    pub fn fill(&self, text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut filled = String::with_capacity(text.len());
        let mut done = 0;
        for (range, value) in self.known(text) {
            filled.extend(&chars[done..range.start]);
            filled.push_str(&value);
            done = range.end;
        }
        filled.extend(&chars[done..]);
        filled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        placeholders(text).into_iter().map(|p| p.label).collect()
    }

    fn parts(display: &str, address: &str) -> (Option<String>, Option<String>) {
        let name = person_name(display, address).unwrap_or_default();
        (name.first, name.last)
    }

    #[test]
    fn placeholders_are_found_by_their_braces() {
        assert_eq!(
            labels("Hällo {Vorname}, am {Termin?} um {time, 24 h} {name }"),
            ["Vorname", "Termin?", "time, 24 h", "name"]
        );
        // Code and formulas are no gaps.
        for text in ["{}", "{ }", "{\"a\": 1}", "{1}", "a { b; }", "{a\nb}", "{x"] {
            assert_eq!(labels(text), [""; 0], "{text}");
        }
        let text = "Hällo {first name}, 😀 {Ort}";
        let found = placeholders(text);
        let chars: Vec<char> = text.chars().collect();
        let cut = |range: &Range<usize>| chars[range.clone()].iter().collect::<String>();
        assert_eq!(cut(&found[0].range), "{first name}");
        assert_eq!(cut(&found[1].range), "{Ort}");
        assert_eq!(found[0].field, Some(TemplateField::FirstName));
        assert_eq!(found[1].field, None);
    }

    #[test]
    fn names_are_read_as_people_write_them() {
        let clara = (Some("Clara".to_owned()), Some("Weber".to_owned()));
        for display in [
            "Clara Weber",
            "Weber, Clara",
            "Dr. Clara Weber",
            "Weber, Dr. Clara",
            "Prof. Dr.-Ing. Clara Weber",
            "Clara Weber (Linden)",
            "Clara Weber | Linden GmbH",
            "Clara Weber - Linden GmbH",
            "Clara Weber via Forum",
            "Clara Weber, MBA",
            "\"Clara Weber\"",
            "Clara M. Weber",
            "WEBER Clara",
            "clara weber",
            "CLARA WEBER",
        ] {
            assert_eq!(parts(display, "cw@kunde.example"), clara, "{display}");
        }
        let name = parts("Anna-Lena von der Heide", "a@kunde.example");
        assert_eq!(name.0.as_deref(), Some("Anna-Lena"));
        assert_eq!(name.1.as_deref(), Some("von der Heide"));
    }

    #[test]
    fn an_uncertain_name_stays_open() {
        // Two last names or two first names.
        assert_eq!(
            parts("Ana García López", "ana@kunde.example"),
            (Some("Ana".to_owned()), None)
        );
        assert_eq!(
            parts("Clara", "c@kunde.example"),
            (Some("Clara".to_owned()), None)
        );
        assert_eq!(parts("C. Weber", "c@kunde.example").0, None);
        for (display, address) in [
            ("", "a@kunde.example"),
            ("clara@kunde.example", "clara@kunde.example"),
            ("Linden GmbH", "post@anders.example"),
            ("Support Team", "help@kunde.example"),
            ("Linden Holzbau", "info@linden.de"),
            ("Linden", "info@linden.de"),
            ("Büro 24", "info@kunde.example"),
            ("Clara Weber, Tom Berg, Ann Fox", "list@kunde.example"),
        ] {
            assert!(person_name(display, address).is_none(), "{display}");
        }
        // The family runs the company.
        assert!(person_name("Clara Linden", "clara@linden.de").is_some());
    }

    #[test]
    fn known_values_are_filled_in_and_gaps_stay() {
        let values = TemplateValues {
            person: person_name("Clara Weber", "cw@kunde.example"),
            today: NaiveDate::from_ymd_opt(2026, 3, 5).expect("date"),
        };
        assert_eq!(
            values.fill("Hallo {VORNAME} {last_name}, ä {Datum}/{date}: {Betrag} {name}."),
            "Hallo Clara Weber, ä 5. März 2026/5 March 2026: {Betrag} Clara Weber."
        );
        let nobody = TemplateValues {
            person: None,
            ..values
        };
        assert_eq!(nobody.fill("Hallo {Vorname}"), "Hallo {Vorname}");
    }
}
