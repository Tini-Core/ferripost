//! What a writing request looks like and how the answer is read while it
//! arrives: the subject line of new mail and the signature the model must not
//! write itself.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

/// The text a request is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TextKind {
    Reply,
    FollowUp,
    Email,
}

impl TextKind {
    fn name(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::FollowUp => "follow-up",
            Self::Email => "email",
        }
    }
}

/// Tells the model what to do with the note from the Ferris bar, which only
/// the model reads, and the text already in the editor. `None` without both.
pub(super) fn request_prompt(kind: TextKind, note: &str, draft: &str) -> Option<String> {
    let kind = kind.name();
    let (note, draft) = (note.trim(), draft.trim());
    let note_line =
        format!("The user's note to you (only you read it, never copy it into the {kind}): {note}");
    let draft_block = format!("The user's draft so far:\n---DRAFT---\n{draft}\n---END DRAFT---");
    match (note.is_empty(), draft.is_empty()) {
        (false, false) => Some(format!(
            "{draft_block}\n{note_line}\nRevise the draft as the note asks and output the complete \
             {kind}. Keep everything the note does not ask to change word for word. If the draft \
             is only notes or bullet points, write them out as the {kind}."
        )),
        (true, false) => Some(format!(
            "{draft_block}\nPolish this draft lightly and output the complete {kind}: fix slips, \
             typos, filler words, punctuation and paragraphs. Keep the wording, facts, order and \
             tone, and add no content. If the draft is only notes or bullet points, write them \
             out as full sentences and keep their meaning."
        )),
        (false, true) => Some(format!("{note_line}\nWrite the {kind} as the note asks.")),
        (true, true) => None,
    }
}

#[derive(Default, PartialEq)]
enum SubjectState {
    #[default]
    Detect,
    Subject,
    Separator,
    Body,
}

/// Takes `SUBJECT: …` and the `---` line below it out of the stream. An answer
/// that starts differently passes through unchanged.
#[derive(Default)]
pub(super) struct SubjectParser {
    state: SubjectState,
    held: String,
}

const SUBJECT_HEADER: &str = "SUBJECT:";

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl SubjectParser {
    /// Returns the subject once it is complete, and text of the mail.
    pub(super) fn feed(&mut self, delta: &str) -> (Option<String>, String) {
        if self.state == SubjectState::Body {
            return (None, delta.to_owned());
        }
        self.held.push_str(delta);
        let mut subject = None;
        if self.state == SubjectState::Detect {
            if let Some(rest) = self.held.strip_prefix(SUBJECT_HEADER) {
                self.held = rest.to_owned();
                self.state = SubjectState::Subject;
            } else if SUBJECT_HEADER.starts_with(self.held.as_str()) {
                return (None, String::new());
            } else {
                return (None, self.pass_held());
            }
        }
        if self.state == SubjectState::Subject {
            let Some((line, rest)) = self.held.split_once('\n') else {
                return (None, String::new());
            };
            subject = non_empty(line);
            self.held = rest.to_owned();
            self.state = SubjectState::Separator;
        }
        // Only a line of dashes separates; everything else is text.
        let text = match self.held.split_once('\n') {
            None if self.held.chars().all(|c| c == '-') => String::new(),
            Some((line, rest)) if is_separator(line) => {
                let rest = rest.to_owned();
                self.pass_held();
                rest
            }
            _ => self.pass_held(),
        };
        (subject, text)
    }

    /// The rest when the stream ends.
    pub(super) fn finish(&mut self) -> (Option<String>, String) {
        let in_subject = self.state == SubjectState::Subject;
        let rest = self.pass_held();
        if in_subject {
            (non_empty(&rest), String::new())
        } else {
            (None, rest)
        }
    }

    fn pass_held(&mut self) -> String {
        self.state = SubjectState::Body;
        std::mem::take(&mut self.held)
    }
}

fn is_separator(line: &str) -> bool {
    let line = line.trim_end();
    line.len() >= 3 && line.chars().all(|c| c == '-')
}

/// Lines at the end in which a signature is looked for.
const TAIL_LINES: usize = 12;

/// Streams text but holds back its end, so that a signature the model wrote
/// against the rules never reaches the editor.
pub(super) struct SignatureFilter {
    signature: String,
    held: String,
}

impl SignatureFilter {
    /// `signature` is the configured one, which is added when sending.
    pub(super) fn new(signature: String) -> Self {
        Self {
            signature,
            held: String::new(),
        }
    }

    pub(super) fn feed(&mut self, delta: &str) -> String {
        self.held.push_str(delta);
        // Everything above the last complete lines that count is final.
        let mut counted = 0;
        let mut split = 0;
        let mut end = self.held.rfind('\n').unwrap_or(0);
        while end > 0 && counted <= TAIL_LINES {
            let start = self.held[..end].rfind('\n').map_or(0, |at| at + 1);
            if !self.held[start..end].trim().is_empty() {
                counted += 1;
            }
            split = start;
            end = start.saturating_sub(1);
        }
        if counted <= TAIL_LINES {
            return String::new();
        }
        let rest = self.held.split_off(split);
        std::mem::replace(&mut self.held, rest)
    }

    pub(super) fn finish(&mut self) -> String {
        strip_signature(&std::mem::take(&mut self.held), &self.signature)
    }
}

/// Streams text but keeps a last line such as `[Your name]` out of it. Small
/// models write one where they do not know the name, although they must not.
#[derive(Default)]
pub(super) struct PlaceholderFilter {
    held: String,
}

/// An end that could still become a placeholder on a line of its own.
static OPEN_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\n\s*(?:\[[^\[\]\n]{0,60}(?:\]\s*)?)?$").expect("open end pattern")
});
static NAME_PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*\[[^\[\]\n]*name[^\[\]\n]*\]\s*$").expect("placeholder pattern")
});

impl PlaceholderFilter {
    pub(super) fn feed(&mut self, delta: &str) -> String {
        self.held.push_str(delta);
        let end = OPEN_END.find(&self.held);
        let rest = self
            .held
            .split_off(end.map_or(self.held.len(), |end| end.start()));
        std::mem::replace(&mut self.held, rest)
    }

    pub(super) fn finish(&mut self) -> String {
        let end = std::mem::take(&mut self.held);
        if NAME_PLACEHOLDER.is_match(&end) {
            String::new()
        } else {
            end
        }
    }
}

static CLOSING_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        "^(?:(?:mit freundlichen|viele(?: liebe)?|liebe|beste|herzliche|freundliche|schöne|sonnige)",
        " grüße(?: aus .+)?|(?:kind|best|warm) regards|regards|sincerely|cheers|lg|vg)$",
    ))
    .expect("closing pattern")
});

fn normalize_line(line: &str) -> String {
    let is_dash = |c: char| matches!(c, '—' | '–' | '-');
    line.to_lowercase()
        .trim_start_matches(|c: char| c.is_whitespace() || is_dash(c))
        .trim_end_matches(|c: char| c.is_whitespace() || is_dash(c) || ",.;:!".contains(c))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Cuts a sign-off or a repeated signature off the end of a text.
pub(super) fn strip_signature(body: &str, signature: &str) -> String {
    let body = body.replace("\r\n", "\n");
    let lines: Vec<&str> = body.trim_end().lines().collect();
    let known: Vec<String> = signature
        .lines()
        .map(normalize_line)
        .filter(|line| line.chars().count() > 1)
        .collect();
    let mut known_lines: HashSet<String> = known.iter().map(|line| line.replace(' ', "")).collect();
    // The model may sign with the first name alone.
    if let Some((first, _)) = known.first().and_then(|line| line.split_once(' '))
        && first.chars().count() > 1
        && !CLOSING_LINE.is_match(&known[0])
    {
        known_lines.insert(first.to_owned());
    }
    let tail = lines.len().saturating_sub(TAIL_LINES);
    let normalized: Vec<String> = lines[tail..]
        .iter()
        .map(|line| normalize_line(line))
        .collect();
    let cut = normalized
        .iter()
        .position(|line| CLOSING_LINE.is_match(line))
        .or_else(|| {
            normalized
                .iter()
                .position(|line| !line.is_empty() && known_lines.contains(&line.replace(' ', "")))
        });
    lines[..cut.map_or(lines.len(), |at| tail + at)]
        .join("\n")
        .trim_end()
        .to_owned()
}
