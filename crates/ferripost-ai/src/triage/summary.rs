//! Deterministic one-line summary without AI.

const SUMMARY_MAX_LEN: usize = 140;

/// Compiled once per process (LazyLock), never per line.
static URL_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"https?://\S+").expect("valid regex"));
static BRACKETS_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\[[^\]]*\]").expect("valid regex"));
static GREETING_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^(?:hallo|hi|hey|moin|servus|guten (?:morgen|tag|abend)|liebe[rs]?|sehr geehrte[rs]?|hello|dear|good (?:morning|afternoon|evening))\b[^.!?\n]{0,60}[,!:]?\s*$",
    )
    .expect("valid regex")
});
static NOISE_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^(?:--+|__+|==+|\*\*+|von:|from:|an:|to:|cc:|datum:|date:|betreff:|subject:|gesendet:|sent:|view (?:this )?(?:email )?in (?:your )?browser|im browser (?:ansehen|anzeigen)|unsubscribe|abmelden|diese e-?mail wurde)",
    )
    .expect("valid regex")
});
static LETTERS_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\p{L}{3,}").expect("valid regex"));

/// Cleans one line: URLs and bracket content removed, invisibles stripped,
/// whitespace collapsed.
fn clean_line(line: &str) -> String {
    let step = URL_RE.replace_all(line, "");
    let step = BRACKETS_RE.replace_all(&step, " ");
    let step = crate::untrusted::strip_invisible(&step);
    step.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Shortens to SUMMARY_MAX_LEN chars at a word boundary with an ellipsis.
fn shorten(text: &str) -> String {
    if text.chars().count() <= SUMMARY_MAX_LEN {
        return text.to_owned();
    }
    let cut: String = text.chars().take(SUMMARY_MAX_LEN - 1).collect();
    let cut = match cut.rfind(' ') {
        Some(space) if space > 80 => &cut[..space],
        _ => &cut,
    };
    let trimmed = cut
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '–' | '-'));
    format!("{trimmed}…")
}

/// Deterministic summary without AI: the first meaningful sentence of the
/// body, cleaned, at most 140 characters. Falls back to the subject.
pub fn extractive_summary(subject: Option<&str>, body: Option<&str>) -> String {
    let fallback_raw = clean_line(subject.unwrap_or(""));
    let fallback = {
        let s = shorten(&fallback_raw);
        if s.is_empty() {
            "Kein Textinhalt".to_owned()
        } else {
            s
        }
    };
    let body = body.unwrap_or("").replace("\r\n", "\n").replace('\r', "\n");
    for raw in body.split('\n') {
        // Quotes are skipped; a signature separator ends the search.
        if raw.trim_start().starts_with('>') {
            continue;
        }
        if raw.trim() == "--" {
            break;
        }
        let line = clean_line(raw);
        if line.chars().count() < 20 {
            continue;
        }
        if GREETING_RE.is_match(&line) || NOISE_RE.is_match(&line) {
            continue;
        }
        if !LETTERS_RE.is_match(&line) {
            continue;
        }
        // First sentence of the line.
        let sentence = first_sentence(&line);
        let picked = if sentence.chars().count() >= 20 {
            sentence
        } else {
            line
        };
        return shorten(&picked);
    }
    fallback
}

/// The first sentence of a line (period/!/? followed by whitespace and an
/// uppercase letter, digit or quote).
fn first_sentence(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'.' || c == b'!' || c == b'?' {
            // Look ahead: whitespace then uppercase/digit/quote.
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() {
                let next = line[j..].chars().next().unwrap_or(' ');
                if next.is_uppercase() || next.is_ascii_digit() || next == '"' || next == '„' {
                    return line[..=i].to_owned();
                }
            }
        }
        i += 1;
    }
    line.to_owned()
}
