//! The mail a guest reads when Ferripost sends an invitation, an update, a
//! cancellation or an answer: subject, plain text and HTML, in German or
//! English. Pure: no database, no clock.
//!
//! The HTML is built for mail programs, not browsers: tables and inline
//! styles (Outlook renders with Word), system fonts, no images, no scripts,
//! nothing loaded from the network. Dark mode is a `prefers-color-scheme`
//! block that clients without support ignore. Every value from an event is
//! HTML-escaped; the only link is the video call address, and only over https.

use ferripost_core::{Language, https_address};

use super::Partstat;

/// Someone named in the mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailPerson {
    pub name: Option<String>,
    pub email: String,
}

impl MailPerson {
    fn display(&self) -> &str {
        self.trimmed_name().unwrap_or(&self.email)
    }

    /// First name for "Message from Mara"; the address when there is no name.
    fn first_name(&self) -> &str {
        self.trimmed_name()
            .and_then(|name| name.split_whitespace().next())
            .unwrap_or(&self.email)
    }

    fn trimmed_name(&self) -> Option<&str> {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
    }
}

/// Date and time of an event in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailWhen {
    /// Date, or date range for events over several days.
    pub date: String,
    /// Time range with the zone abbreviation; `None` for all-day events.
    pub time: Option<String>,
    /// "Time zone: Berlin (Europe/Berlin)"; `None` for all-day events and UTC.
    pub zone: Option<String>,
}

impl MailWhen {
    pub fn on_one_line(&self) -> String {
        match &self.time {
            Some(time) => format!("{}, {time}", self.date),
            None => self.date.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailEvent {
    pub title: Option<String>,
    pub when: Option<MailWhen>,
    pub location: Option<String>,
    /// Video call address.
    pub link: Option<String>,
    pub repeats: Option<String>,
}

/// What changed in an update, with the previous value for the reader. The
/// outer `Option` says whether a field changed, the inner one what it was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailChanges {
    /// Previous date and time on one line.
    pub when: Option<String>,
    pub title: Option<Option<String>>,
    pub location: Option<Option<String>>,
    pub link: Option<Option<String>>,
    /// Notes changed; their old text is not repeated.
    pub notes: bool,
}

impl MailChanges {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A mail from the organizer that describes the event.
#[derive(Debug, Clone)]
pub struct EventMail {
    pub kind: EventMailKind,
    pub event: MailEvent,
    pub organizer: MailPerson,
    pub guests: Vec<String>,
    pub notes: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
pub enum EventMailKind {
    Invite,
    /// An invitation sent again to a guest who has not answered.
    Reminder,
    /// The event sent to someone who is not a guest (METHOD:PUBLISH).
    Info,
    Update {
        changes: MailChanges,
        /// The schedule changed, so guests are asked to answer again.
        needs_answer: bool,
    },
    Cancel,
}

/// A short mail: one person says one thing about an event.
#[derive(Debug, Clone)]
pub struct AnswerMail {
    pub kind: AnswerMailKind,
    pub event: MailEvent,
    /// The guest, or for `Keep` the organizer.
    pub speaker: MailPerson,
    pub comment: Option<String>,
}

#[derive(Debug, Clone)]
pub enum AnswerMailKind {
    Reply(Partstat),
    /// A guest proposes another time (METHOD:COUNTER); the event carries the
    /// time as it stands.
    Proposal(MailWhen),
    /// The organizer keeps the time a guest wanted changed
    /// (METHOD:DECLINECOUNTER).
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedMail {
    pub subject: String,
    pub text: String,
    pub html: String,
}

const SANS: &str =
    "-apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif";
const SERIF: &str = "Georgia, 'Times New Roman', Times, serif";
const PAGE: &str = "#f4f1ea";
const SHEET: &str = "#fdfcf8";
const INK: &str = "#17150f";
const BODY: &str = "#26221a";
const MUTED: &str = "#655e50";
const LINE: &str = "#dad4c6";
const ACCENT: &str = "#b03a23";
const TINT: &str = "#f6f2e9";
const YES: &str = "#2f6b3a";
const MAYBE: &str = "#7d5300";
const DARK_CSS: &str = "
@media (prefers-color-scheme: dark) {
  .s-bg { background-color: #17150f !important; }
  .s-sheet { background-color: #201d17 !important; }
  .s-tint { background-color: #29251e !important; }
  .s-line { border-color: #3d382e !important; }
  .s-ink { color: #ece6d8 !important; }
  .s-body { color: #ddd6c6 !important; }
  .s-muted { color: #a69d8e !important; }
  .s-acc { color: #e47a5f !important; }
  .s-ok { color: #86c08f !important; }
  .s-maybe { color: #d9b062 !important; }
  .s-no { color: #e47a5f !important; }
}";

/// Copy of the mail: the German and the English wording side by side.
#[derive(Clone, Copy)]
struct Copy(Language);

impl Copy {
    fn t(self, de: &'static str, en: &'static str) -> &'static str {
        match self.0 {
            Language::De => de,
            Language::En => en,
        }
    }

    fn when(self) -> &'static str {
        self.t("Wann", "When")
    }
    fn place(self) -> &'static str {
        self.t("Ort", "Where")
    }
    fn video(self) -> &'static str {
        self.t("Videoanruf", "Video call")
    }
    fn guests(self) -> &'static str {
        self.t("Gäste", "Guests")
    }
    fn repeats(self) -> &'static str {
        self.t("Wiederholung", "Repeats")
    }
    fn notes(self) -> &'static str {
        self.t("Notizen", "Notes")
    }
    fn from(self) -> &'static str {
        self.t("Von", "From")
    }
    fn before(self) -> &'static str {
        self.t("Vorher", "Before")
    }
    fn changed(self) -> &'static str {
        self.t("Geändert", "Changed")
    }
    fn none(self) -> &'static str {
        self.t("keiner", "none")
    }
    fn regarding(self) -> &'static str {
        self.t("Termin", "Event")
    }
    fn proposed(self) -> &'static str {
        self.t("Vorgeschlagen", "Proposed")
    }
    fn untitled(self) -> &'static str {
        self.t("(ohne Titel)", "(no title)")
    }

    fn title(self, event: &MailEvent) -> &str {
        event
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| self.untitled())
    }

    fn message_from(self, name: &str) -> String {
        format!("{} {name}", self.t("Nachricht von", "Message from"))
    }

    fn comment_from(self, name: &str) -> String {
        format!("{} {name}", self.t("Kommentar von", "Comment from"))
    }

    fn subject(self, prefix: &str, event: &MailEvent) -> String {
        let title = event.title.as_deref().unwrap_or_default();
        let title = title
            .split(['\r', '\n'])
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let title: String = title.trim().chars().take(200).collect();
        if title.is_empty() {
            format!("{prefix}: {}", self.untitled())
        } else {
            format!("{prefix}: {title}")
        }
    }

    /// The word for what a mail is.
    fn kicker(self, kind: &EventMailKind) -> &'static str {
        match kind {
            EventMailKind::Invite => self.t("Einladung", "Invitation"),
            EventMailKind::Reminder => self.t("Erinnerung", "Reminder"),
            EventMailKind::Info => self.t("Zur Information", "For your information"),
            EventMailKind::Update { .. } => self.t("Geänderte Einladung", "Updated invitation"),
            EventMailKind::Cancel => self.t("Abgesagt", "Canceled"),
        }
    }

    fn event_subject(self, kind: &EventMailKind) -> &'static str {
        match kind {
            EventMailKind::Update { .. } => self.t("Aktualisierte Einladung", "Updated invitation"),
            EventMailKind::Cancel => self.t("Termin abgesagt", "Canceled event"),
            other => self.kicker(other),
        }
    }

    fn answer_subject(self, kind: &AnswerMailKind) -> &'static str {
        match kind {
            AnswerMailKind::Reply(Partstat::Accepted) => self.t("Zugesagt", "Accepted"),
            AnswerMailKind::Reply(Partstat::Declined) => self.t("Abgesagt", "Declined"),
            AnswerMailKind::Reply(_) => self.t("Vielleicht", "Maybe"),
            AnswerMailKind::Proposal(_) => self.t("Neue Zeit vorgeschlagen", "New time proposed"),
            AnswerMailKind::Keep => self.t("Zeit bleibt", "Time stays"),
        }
    }

    /// The sentence a short mail opens with.
    fn statement(self, mail: &AnswerMail) -> String {
        let name = mail.speaker.display();
        let rest = match mail.kind {
            AnswerMailKind::Reply(Partstat::Accepted) => self.t("hat zugesagt.", "accepted."),
            AnswerMailKind::Reply(Partstat::Declined) => self.t("hat abgesagt.", "declined."),
            AnswerMailKind::Reply(_) => {
                self.t("hat mit Vielleicht geantwortet.", "answered maybe.")
            }
            AnswerMailKind::Proposal(_) => {
                self.t("schlägt eine neue Zeit vor.", "proposes a new time.")
            }
            AnswerMailKind::Keep => self.t("bleibt bei der Zeit.", "keeps the time."),
        };
        format!("{name} {rest}")
    }

    /// The highlighted line above the details: a statement and what it means
    /// for the reader.
    fn banner(self, kind: &EventMailKind) -> Option<(String, Option<&'static str>)> {
        match kind {
            EventMailKind::Cancel => Some((
                self.t(
                    "Dieser Termin findet nicht statt.",
                    "This event will not take place.",
                )
                .to_owned(),
                None,
            )),
            EventMailKind::Reminder => Some((
                self.t(
                    "Diese Einladung wartet noch auf eine Antwort.",
                    "This invitation is still waiting for your answer.",
                )
                .to_owned(),
                None,
            )),
            EventMailKind::Update {
                changes,
                needs_answer,
            } => {
                let fields: Vec<&str> = [
                    (changes.when.is_some(), self.t("Zeit", "time")),
                    (changes.title.is_some(), self.t("Titel", "title")),
                    (changes.location.is_some(), self.t("Ort", "place")),
                    (changes.link.is_some(), self.t("Videoanruf", "video call")),
                    (changes.notes, self.t("Notizen", "notes")),
                ]
                .into_iter()
                .filter_map(|(changed, word)| changed.then_some(word))
                .collect();
                let list = join_words(&fields, self.t("und", "and"));
                if fields.is_empty() {
                    return None;
                }
                let line = match self.0 {
                    Language::En => {
                        let mut chars = list.chars();
                        let first = chars.next().map(|c| c.to_ascii_uppercase());
                        format!("{}{} changed.", first.unwrap_or_default(), chars.as_str())
                    }
                    Language::De if fields.len() == 1 && !changes.notes => {
                        format!("{list} hat sich geändert.")
                    }
                    Language::De => format!("{list} haben sich geändert."),
                };
                let rest = if *needs_answer {
                    self.t("Bitte erneut antworten.", "Please answer again.")
                } else {
                    self.t(
                        "Die bisherige Antwort bleibt gültig.",
                        "Your answer still stands.",
                    )
                };
                Some((line, Some(rest)))
            }
            EventMailKind::Invite | EventMailKind::Info => None,
        }
    }

    /// Title and text of the hint at the end.
    fn event_foot(self, kind: &EventMailKind) -> (&'static str, String) {
        let calendar = self.t("Im Kalender", "In your calendar");
        let (title, text) = match kind {
            EventMailKind::Info => (
                calendar,
                self.t(
                    "Über die angehängte Datei invite.ics lässt sich der Termin in den Kalender übernehmen. Eine Antwort wird nicht erwartet, Aktualisierungen folgen nicht.",
                    "Open the attached invite.ics to add the event to your calendar. You are not asked to answer, and you will not get updates.",
                ),
            ),
            EventMailKind::Cancel => (
                calendar,
                self.t(
                    "Das Mailprogramm bietet an, den Termin aus dem Kalender zu entfernen, oder erledigt das selbst.",
                    "Your mail program offers to remove the event from your calendar, or does so on its own.",
                ),
            ),
            EventMailKind::Update {
                needs_answer: false,
                ..
            } => (
                calendar,
                self.t(
                    "Das Mailprogramm bietet an, den Termin im Kalender zu aktualisieren, oder erledigt das selbst. Die bisherige Antwort bleibt gültig, sonst ist nichts zu tun.",
                    "Your mail program offers to update the event in your calendar, or does so on its own. Your answer still stands, so there is nothing else to do.",
                ),
            ),
            _ => (
                self.t("Antworten", "How to answer"),
                self.t(
                    "Mit den Schaltflächen Zusagen, Vielleicht oder Absagen, die das Mailprogramm zu dieser Einladung anzeigt. Zeigt es keine, lässt sich der Termin über die angehängte Datei invite.ics in den Kalender übernehmen. Der Kalender zeigt die Zeit in der eigenen Zeitzone.",
                    "Use the Accept, Maybe or Decline buttons your mail program shows with this invitation. If it shows none, open the attached invite.ics to add the event to your calendar. Your calendar shows the time in your own time zone.",
                ),
            ),
        };
        (title, text.to_owned())
    }

    fn answer_foot(self, mail: &AnswerMail) -> (&'static str, String) {
        let text = match mail.kind {
            AnswerMailKind::Reply(_) => {
                let name = mail.speaker.first_name();
                match self.0 {
                    Language::De => format!(
                        "Über die angehängte Kalenderantwort übernimmt der Kalender die Antwort von {name}."
                    ),
                    Language::En => format!(
                        "The attached calendar reply lets your calendar record {name}'s answer."
                    ),
                }
            }
            AnswerMailKind::Proposal(_) => self
                .t(
                    "Über den angehängten Kalendervorschlag zeigt der Kalender die neue Zeit. Es ändert sich nichts, solange der Vorschlag nicht angenommen wird.",
                    "The attached calendar proposal lets your calendar show the new time. Nothing changes unless you accept it.",
                )
                .to_owned(),
            AnswerMailKind::Keep => self
                .t(
                    "Der Termin bleibt im Kalender, wie er ist. Die bisherige Antwort bleibt gültig.",
                    "The event stays in your calendar as it is. Your answer still stands.",
                )
                .to_owned(),
        };
        (self.t("Im Kalender", "In your calendar"), text)
    }
}

/// "a, b and c".
pub(super) fn join_words<S: AsRef<str>>(items: &[S], and: &str) -> String {
    let Some((last, rest)) = items.split_last() else {
        return String::new();
    };
    if rest.is_empty() {
        return last.as_ref().to_owned();
    }
    let rest: Vec<&str> = rest.iter().map(AsRef::as_ref).collect();
    format!("{} {and} {}", rest.join(", "), last.as_ref())
}

pub(super) fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn unix_breaks(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

/// Escaped text that keeps its line breaks.
fn html_lines(value: &str) -> String {
    escape_html(&unix_breaks(value)).replace('\n', "<br>")
}

fn html_paragraphs(value: &str) -> String {
    let text = unix_breaks(value);
    let parts: Vec<&str> = text
        .split("\n\n")
        .map(|part| part.trim_matches('\n'))
        .filter(|part| !part.is_empty())
        .collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let margin = if i == last { "0" } else { "0 0 12px 0" };
            format!("<p style=\"margin:{margin};\">{}</p>", html_lines(part))
        })
        .collect()
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

// --- Plain text ------------------------------------------------------------

fn mail_text(lines: &[String]) -> String {
    unix_breaks(&lines.join("\n")).replace('\n', "\r\n")
}

fn event_text(mail: &EventMail, c: Copy) -> String {
    let event = &mail.event;
    let none = MailChanges::default();
    let changes = match &mail.kind {
        EventMailKind::Update { changes, .. } => changes,
        _ => &none,
    };
    let before =
        |was: Option<&str>| format!("  {}: {}", c.before(), filled(was).unwrap_or(c.none()));
    let mut out = vec![
        format!("{}: {}", c.kicker(&mail.kind), c.title(event)),
        format!(
            "{} {} <{}>",
            c.from(),
            mail.organizer.display(),
            mail.organizer.email
        ),
        String::new(),
    ];
    if let Some((strong, rest)) = c.banner(&mail.kind) {
        out.push(match rest {
            Some(rest) => format!("{strong} {rest}"),
            None => strong,
        });
        out.push(String::new());
    }
    if let Some(message) = &mail.message {
        out.push(format!("{}:", c.message_from(mail.organizer.first_name())));
        out.push(message.clone());
        out.push(String::new());
    }
    if let Some(was) = &changes.title {
        out.push(before(was.as_deref()));
    }
    if let Some(when) = &event.when {
        out.push(format!("{}: {}", c.when(), when.on_one_line()));
        out.extend(when.zone.iter().map(|zone| format!("  {zone}")));
    }
    if let Some(was) = &changes.when {
        out.push(before(Some(was)));
    }
    if let Some(repeats) = &event.repeats {
        out.push(format!("{}: {repeats}", c.repeats()));
    }
    for (label, value, was) in [
        (c.place(), &event.location, &changes.location),
        (c.video(), &event.link, &changes.link),
    ] {
        if value.is_some() || was.is_some() {
            out.push(format!("{label}: {}", value.as_deref().unwrap_or(c.none())));
        }
        if let Some(was) = was {
            out.push(before(was.as_deref()));
        }
    }
    if !mail.guests.is_empty() {
        out.push(format!("{}: {}", c.guests(), mail.guests.join(", ")));
    }
    if let Some(notes) = &mail.notes {
        out.extend([String::new(), format!("{}:", c.notes()), notes.clone()]);
    }
    let (title, text) = c.event_foot(&mail.kind);
    out.extend([String::new(), format!("{title}: {text}")]);
    mail_text(&out)
}

fn answer_text(mail: &AnswerMail, c: Copy) -> String {
    let event = &mail.event;
    let mut out = vec![c.statement(mail), String::new()];
    if let Some(comment) = &mail.comment {
        out.push(format!("{}:", c.comment_from(mail.speaker.first_name())));
        out.extend([comment.clone(), String::new()]);
    }
    out.push(format!("{}: {}", c.regarding(), c.title(event)));
    match (&mail.kind, &event.when) {
        (AnswerMailKind::Proposal(proposed), was) => {
            out.push(format!("{}: {}", c.proposed(), proposed.on_one_line()));
            out.extend(proposed.zone.iter().map(|zone| format!("  {zone}")));
            if let Some(was) = was {
                out.push(format!("  {}: {}", c.before(), was.on_one_line()));
            }
        }
        (_, Some(when)) => out.push(format!("{}: {}", c.when(), when.on_one_line())),
        _ => {}
    }
    if let Some(location) = &event.location {
        out.push(format!("{}: {location}", c.place()));
    }
    out.extend([String::new(), c.answer_foot(mail).1]);
    mail_text(&out)
}

// --- HTML ------------------------------------------------------------------

fn html_row(label: &str, value: &str) -> String {
    format!(
        "\n<tr>\n<td class=\"s-muted s-line\" valign=\"top\" width=\"120\" style=\"font-family:{SANS};width:120px;padding:12px 16px 12px 0;border-top:1px solid {LINE};font-size:14px;line-height:20px;color:{MUTED};\">{}</td>\n<td class=\"s-body s-line\" valign=\"top\" style=\"font-family:{SANS};padding:12px 0;border-top:1px solid {LINE};font-size:16px;line-height:24px;color:{BODY};\">{value}</td>\n</tr>",
        escape_html(label)
    )
}

fn html_muted(value: &str) -> String {
    format!(
        "<span class=\"s-muted\" style=\"color:{MUTED};font-size:14px;line-height:20px;\">{}</span>",
        escape_html(value)
    )
}

fn html_before(was: Option<&str>, c: Copy) -> String {
    format!(
        "<div class=\"s-muted\" style=\"font-family:{SANS};font-size:14px;line-height:20px;color:{MUTED};margin-top:2px;\">{}: <del>{}</del></div>",
        c.before(),
        escape_html(filled(was).unwrap_or(c.none()))
    )
}

fn html_changed(c: Copy) -> String {
    format!(
        "<span class=\"s-acc\" style=\"font-family:{SANS};font-size:13px;line-height:20px;font-weight:600;color:{ACCENT};\">{}</span><br>",
        c.changed()
    )
}

fn html_box(title: Option<&str>, body: &str) -> String {
    let title = title.map_or_else(String::new, |title| {
        format!(
            "<p class=\"s-ink\" style=\"margin:0 0 4px 0;font-size:14px;line-height:20px;font-weight:600;color:{INK};\">{}</p>",
            escape_html(title)
        )
    });
    format!(
        "\n<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"border-collapse:collapse;margin:0 0 20px 0;\">\n<tr><td class=\"s-tint s-line\" style=\"font-family:{SANS};background-color:{TINT};border:1px solid {LINE};padding:14px 16px;\">\n{title}\n<div class=\"s-body\" style=\"font-size:15px;line-height:22px;color:{BODY};\">{body}</div>\n</td></tr></table>"
    )
}

fn html_when(when: &MailWhen) -> String {
    let mut lines = vec![escape_html(&when.date)];
    lines.extend(when.time.iter().map(|time| escape_html(time)));
    lines.extend(when.zone.iter().map(|zone| html_muted(zone)));
    lines.join("<br>")
}

/// The page around the content: `head`, highlighted boxes, the table of
/// details, further text and the hint at the end.
fn html_page(
    subject: &str,
    c: Copy,
    blocks: &[String],
    rows: &str,
    notes: &str,
    foot: (&str, String),
) -> String {
    let blocks = blocks
        .iter()
        .filter(|b| !b.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<!DOCTYPE html>
<html lang=\"{lang}\">
<head>
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<meta name=\"color-scheme\" content=\"light dark\">
<title>{subject}</title>
<style>{DARK_CSS}
</style>
</head>
<body class=\"s-bg\" style=\"margin:0;padding:0;background-color:{PAGE};\">
<table role=\"presentation\" class=\"s-bg\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"border-collapse:collapse;background-color:{PAGE};\">
<tr><td align=\"center\" style=\"padding:24px 12px;\">
<table role=\"presentation\" class=\"s-sheet s-line\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"border-collapse:collapse;max-width:600px;background-color:{SHEET};border:1px solid {LINE};\">
<tr><td style=\"font-family:{SANS};padding:28px;text-align:left;\">
{blocks}
<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"border-collapse:collapse;margin:0 0 20px 0;\">{rows}
<tr><td colspan=\"2\" class=\"s-line\" style=\"border-top:1px solid {LINE};font-size:0;line-height:0;\">&nbsp;</td></tr></table>
{notes}<p class=\"s-muted\" style=\"font-family:{SANS};margin:0;font-size:14px;line-height:21px;color:{MUTED};\"><strong class=\"s-ink\" style=\"color:{INK};font-weight:600;\">{foot_title}.</strong> {foot_text}</p>
</td></tr></table>
</td></tr></table>
</body>
</html>
",
        lang = c.t("de", "en"),
        subject = escape_html(subject),
        foot_title = escape_html(foot.0),
        foot_text = escape_html(&foot.1),
    )
}

fn event_html(mail: &EventMail, subject: &str, c: Copy) -> String {
    let event = &mail.event;
    let none = MailChanges::default();
    let changes = match &mail.kind {
        EventMailKind::Update { changes, .. } => changes,
        _ => &none,
    };
    let was_title = changes.title.as_ref().map(|t| html_before(t.as_deref(), c));
    let head = format!(
        "<p class=\"s-acc\" style=\"font-family:{SANS};margin:0 0 6px 0;font-size:14px;line-height:20px;font-weight:600;color:{ACCENT};\">{kicker}</p>
<h1 class=\"s-ink\" style=\"margin:0 0 6px 0;font-family:{SERIF};font-size:26px;line-height:32px;font-weight:400;color:{INK};\">{title}</h1>
{was}<p class=\"s-muted\" style=\"font-family:{SANS};margin:{margin} 0 20px 0;font-size:14px;line-height:20px;color:{MUTED};\">{from} {name} · {email}</p>",
        kicker = c.kicker(&mail.kind),
        title = escape_html(c.title(event)),
        margin = if was_title.is_some() { "6px" } else { "0" },
        was = was_title.unwrap_or_default(),
        from = c.from(),
        name = escape_html(mail.organizer.display()),
        email = escape_html(&mail.organizer.email),
    );
    let banner = c
        .banner(&mail.kind)
        .map_or_else(String::new, |(strong, rest)| {
            let rest = rest.map_or_else(String::new, |rest| format!(" {rest}"));
            html_box(
                None,
                &format!("<strong class=\"s-ink\" style=\"color:{INK};\">{strong}</strong>{rest}"),
            )
        });
    let message = mail.message.as_deref().map_or_else(String::new, |text| {
        html_box(
            Some(&c.message_from(mail.organizer.first_name())),
            &html_paragraphs(text),
        )
    });

    let mark = |changed: bool| {
        if changed {
            html_changed(c)
        } else {
            String::new()
        }
    };
    let mut rows = String::new();
    if let Some(when) = &event.when {
        let was = changes.when.as_deref();
        rows += &html_row(
            c.when(),
            &format!(
                "{}{}{}",
                mark(was.is_some()),
                html_when(when),
                was.map_or_else(String::new, |was| html_before(Some(was), c))
            ),
        );
    }
    if let Some(repeats) = &event.repeats {
        rows += &html_row(c.repeats(), &escape_html(repeats));
    }
    let link = event.link.as_deref().map(|link| {
        let shown = escape_html(link);
        match https_address(Some(link)) {
            Some(href) => format!(
                "<a class=\"s-acc\" href=\"{}\" style=\"color:{ACCENT};text-decoration:underline;word-break:break-all;\">{shown}</a>",
                escape_html(&href)
            ),
            None => shown,
        }
    });
    for (label, value, was) in [
        (
            c.place(),
            event.location.as_deref().map(escape_html),
            &changes.location,
        ),
        (c.video(), link, &changes.link),
    ] {
        if value.is_none() && was.is_none() {
            continue;
        }
        rows += &html_row(
            label,
            &format!(
                "{}{}{}",
                mark(was.is_some()),
                value.unwrap_or_else(|| html_muted(c.none())),
                was.as_ref()
                    .map_or_else(String::new, |was| html_before(was.as_deref(), c))
            ),
        );
    }
    if !mail.guests.is_empty() {
        rows += &html_row(c.guests(), &escape_html(&mail.guests.join(", ")));
    }

    let notes = mail.notes.as_deref().map_or_else(String::new, |notes| {
        let changed = if changes.notes {
            format!(
                " · <span class=\"s-acc\" style=\"color:{ACCENT};\">{}</span>",
                c.changed()
            )
        } else {
            String::new()
        };
        format!(
            "<p class=\"s-ink\" style=\"font-family:{SANS};margin:0 0 4px 0;font-size:14px;line-height:20px;font-weight:600;color:{INK};\">{}{changed}</p>
<p class=\"s-body\" style=\"font-family:{SANS};margin:0 0 20px 0;font-size:16px;line-height:24px;color:{BODY};\">{}</p>
",
            c.notes(),
            html_lines(notes)
        )
    });
    html_page(
        subject,
        c,
        &[head, banner, message],
        &rows,
        &notes,
        c.event_foot(&mail.kind),
    )
}

fn answer_html(mail: &AnswerMail, subject: &str, c: Copy) -> String {
    let event = &mail.event;
    // An answer carries its colour and mark; a proposal and its refusal are
    // plain statements.
    let (class, color, mark) = match mail.kind {
        AnswerMailKind::Reply(Partstat::Accepted) => ("s-ok", YES, "✓"),
        AnswerMailKind::Reply(Partstat::Declined) => ("s-no", ACCENT, "✕"),
        AnswerMailKind::Reply(_) => ("s-maybe", MAYBE, "?"),
        _ => ("s-ink", INK, ""),
    };
    let mark = if mark.is_empty() {
        String::new()
    } else {
        format!("<span aria-hidden=\"true\">{mark}&nbsp;</span>")
    };
    let kicker = match mail.kind {
        AnswerMailKind::Proposal(_) => c.t("Vorschlag", "Proposal"),
        _ => c.t("Antwort", "Answer"),
    };
    let head = format!(
        "<p class=\"s-muted\" style=\"font-family:{SANS};margin:0 0 6px 0;font-size:14px;line-height:20px;color:{MUTED};\">{kicker} · {}</p>
<h1 class=\"{class}\" style=\"margin:0 0 20px 0;font-family:{SERIF};font-size:24px;line-height:30px;font-weight:400;color:{color};\">{mark}{}</h1>",
        escape_html(&mail.speaker.email),
        escape_html(&c.statement(mail)),
    );
    let title = format!(
        "<strong class=\"s-ink\" style=\"color:{INK};\">{}</strong>",
        escape_html(c.title(event))
    );
    let was = event.when.as_ref().map(MailWhen::on_one_line);
    let mut rows = match (&mail.kind, &was) {
        (AnswerMailKind::Proposal(proposed), _) => {
            html_row(c.regarding(), &title)
                + &html_row(
                    c.proposed(),
                    &(html_when(proposed)
                        + &was
                            .as_deref()
                            .map_or_else(String::new, |was| html_before(Some(was), c))),
                )
        }
        (_, Some(when)) => html_row(c.regarding(), &format!("{title}<br>{}", escape_html(when))),
        _ => html_row(c.regarding(), &title),
    };
    if let Some(location) = &event.location {
        rows += &html_row(c.place(), &escape_html(location));
    }
    let comment = mail.comment.as_deref().map_or_else(String::new, |comment| {
        html_box(
            Some(&c.comment_from(mail.speaker.first_name())),
            &html_lines(comment),
        )
    });
    html_page(subject, c, &[head, comment], &rows, "", c.answer_foot(mail))
}

/// Subject, plain text and HTML of a mail that describes an event.
pub fn render_event_mail(mail: &EventMail, lang: Language) -> RenderedMail {
    let c = Copy(lang);
    let subject = c.subject(c.event_subject(&mail.kind), &mail.event);
    RenderedMail {
        text: event_text(mail, c),
        html: event_html(mail, &subject, c),
        subject,
    }
}

/// Subject, plain text and HTML of an answer, a proposal or its refusal.
pub fn render_answer_mail(mail: &AnswerMail, lang: Language) -> RenderedMail {
    let c = Copy(lang);
    let subject = c.subject(c.answer_subject(&mail.kind), &mail.event);
    RenderedMail {
        text: answer_text(mail, c),
        html: answer_html(mail, &subject, c),
        subject,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event() -> MailEvent {
        MailEvent {
            title: Some("Plan <b>review</b>\r\nBcc: x@example.org".into()),
            when: Some(MailWhen {
                date: "Monday 5 January 2026".into(),
                time: Some("10:00 – 11:00 CET".into()),
                zone: Some("Time zone: Berlin (Europe/Berlin)".into()),
            }),
            location: Some("Room \"4\"".into()),
            link: Some("javascript:alert(1)".into()),
            repeats: None,
        }
    }

    fn mara() -> MailPerson {
        MailPerson {
            name: Some("Mara Lind".into()),
            email: "mara@example.org".into(),
        }
    }

    fn mail(kind: EventMailKind) -> EventMail {
        EventMail {
            kind,
            event: event(),
            organizer: mara(),
            guests: vec!["Jo".into(), "Kim (optional)".into()],
            notes: Some("Bring\nnotes".into()),
            message: Some("Hello\n\nSee you".into()),
        }
    }

    #[test]
    fn values_from_the_event_cannot_break_out() {
        let out = render_event_mail(&mail(EventMailKind::Invite), Language::En);
        assert_eq!(
            out.subject,
            "Invitation: Plan <b>review</b> Bcc: x@example.org"
        );
        assert!(!out.html.contains("<b>review"));
        assert!(!out.html.contains("href="), "only https becomes a link");
        assert!(out.html.contains("Room &quot;4&quot;"));
        assert!(!out.text.replace("\r\n", "").contains(['\r', '\n']));
    }

    #[test]
    fn update_names_every_change_and_the_old_value() {
        let changes = MailChanges {
            when: Some("Friday 2 January 2026".into()),
            location: Some(None),
            ..MailChanges::default()
        };
        let kind = EventMailKind::Update {
            changes,
            needs_answer: true,
        };
        let en = render_event_mail(&mail(kind.clone()), Language::En);
        assert!(
            en.text
                .contains("Time and place changed. Please answer again.")
        );
        assert!(en.text.contains("  Before: Friday 2 January 2026"));
        assert!(en.text.contains("  Before: none"));
        let de = render_event_mail(&mail(kind), Language::De);
        assert!(de.text.contains("Zeit und Ort haben sich geändert."));
        assert!(de.subject.starts_with("Aktualisierte Einladung: "));
    }

    #[test]
    fn answers_open_with_who_said_what() {
        let answer = |kind| AnswerMail {
            kind,
            event: event(),
            speaker: mara(),
            comment: Some("Late <5 min".into()),
        };
        let yes = render_answer_mail(
            &answer(AnswerMailKind::Reply(Partstat::Accepted)),
            Language::De,
        );
        assert!(yes.text.starts_with("Mara Lind hat zugesagt."));
        assert!(yes.html.contains("Kommentar von Mara"));
        assert!(yes.html.contains("Late &lt;5 min"));
        let proposal = AnswerMailKind::Proposal(MailWhen {
            date: "Tuesday 6 January 2026".into(),
            time: None,
            zone: None,
        });
        let other = render_answer_mail(&answer(proposal), Language::En);
        assert!(other.subject.starts_with("New time proposed: "));
        assert!(other.text.contains("Proposed: Tuesday 6 January 2026"));
        assert!(
            other
                .text
                .contains("  Before: Monday 5 January 2026, 10:00 – 11:00 CET")
        );
    }
}
