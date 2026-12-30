//! Text templates in a mail: they are inserted at the cursor with the name of
//! the recipient filled in, and what is still open is marked until somebody
//! fills it in.

use std::ops::Range;
use std::rc::Rc;

use ferripost_core::{PersonName, Placeholder, TemplateValues, placeholders};
use ferripost_db::repos::MailTemplate;
use gpui::{App, Context, FocusHandle};

use super::mail_core::{Composer, Envelope, MailCore};
use super::reply_logic::own_text;
use super::rich_document::RichDocument;
use super::rich_editor::RichEditorView;
use super::send_state::ComposerPhase;

/// Finds how the person with an address is called.
pub(crate) type NameLookup = Rc<dyn Fn(&str) -> Option<PersonName>>;

/// The placeholders in the user's own words. Those of a forwarded mail are
/// text of somebody else.
pub(super) fn open_gaps(text: &str) -> Vec<Placeholder> {
    placeholders(own_text(text))
}

impl MailCore {
    /// What can be filled in for this mail. A name only if there is no doubt
    /// whom it greets.
    fn template_values(&self, envelope: &Envelope) -> TemplateValues {
        let person = match (&envelope.to[..], &self.name_of) {
            ([address], Some(name_of)) => name_of(address),
            _ => None,
        };
        TemplateValues {
            person,
            today: chrono::Local::now().date_naive(),
        }
    }

    /// The gaps that would go out with the mail, as they are written.
    pub(super) fn gap_labels(&self, own_subject: bool, cx: &App) -> Vec<String> {
        let subject = if own_subject { &self.subject } else { "" };
        let subject = placeholders(subject);
        let text = open_gaps(self.editor.read(cx).document().to_plain_text());
        let mut labels: Vec<String> = Vec::new();
        for gap in subject.iter().chain(&text) {
            let label = format!("{{{}}}", gap.label);
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        labels
    }
}

/// Puts a template where the cursor is and selects its first gap.
fn insert(doc: &mut RichDocument, template: &MailTemplate, values: &TemplateValues) {
    let mut part = RichDocument::from_draft(&template.body_text, &template.body_html);
    part.replace_all(&values.known(part.to_plain_text()));
    if part.is_empty() {
        return;
    }
    // Below the header of a forwarded mail it would look like its text.
    let own = own_text(doc.to_plain_text());
    if own.len() < doc.to_plain_text().len() {
        let written = own.trim_end().chars().count();
        let limit = own.chars().count();
        let selected = doc.selection().map_or(doc.cursor(), |range| range.end);
        if selected >= limit {
            doc.set_cursor(written);
            if written > 0 {
                part.set_cursor(0);
                part.insert_text("\n\n");
            }
        }
    }
    let inserted = doc.insert_document(&part);
    let gap = open_gaps(doc.to_plain_text())
        .into_iter()
        .find(|gap| gap.range.start >= inserted.start && gap.range.end <= inserted.end);
    if let Some(gap) = gap {
        doc.select(gap.range);
    }
}

/// The gap that Tab goes to: the next one behind the cursor, or the first.
fn next_gap(doc: &RichDocument) -> Option<Range<usize>> {
    let gaps = open_gaps(doc.to_plain_text());
    let at = doc.selection().map_or(doc.cursor(), |range| range.end);
    let next = gaps.iter().find(|gap| gap.range.start >= at);
    next.or(gaps.first()).map(|gap| gap.range.clone())
}

impl RichEditorView {
    /// Selects the next gap, so that typing replaces it. Returns `false` when
    /// there is none.
    pub(super) fn go_to_gap(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(gap) = next_gap(self.document()) else {
            return false;
        };
        self.with_document(|doc| doc.select(gap), cx);
        true
    }
}

/// Templates in every view in which a mail is written.
pub(crate) trait Templates: Composer {
    fn look_up_names_with(&mut self, name_of: NameLookup) {
        self.core_mut().name_of = Some(name_of);
    }

    /// Whether the text may be changed now.
    fn takes_template(&self, cx: &App) -> bool {
        self.core().phase != ComposerPhase::Sending && !self.ferris_bar().read(cx).is_busy()
    }

    fn insert_template(&mut self, template: &MailTemplate, cx: &mut Context<Self>) {
        let envelope = self.envelope(cx);
        let has_subject = self.subject_field().is_some();
        let core = self.core_mut();
        let values = core.template_values(&envelope);
        // A reply keeps the subject of the conversation.
        if has_subject && core.subject.trim().is_empty() {
            core.subject = values.fill(template.subject.trim());
        }
        core.editor.update(cx, |editor, cx| {
            editor.with_document(|doc| insert(doc, template, &values), cx);
            editor.request_focus(cx);
        });
        cx.notify();
    }

    /// The user's own words as a new template.
    fn as_template(&self, cx: &App) -> MailTemplate {
        let core = self.core();
        let mut text = core.editor.read(cx).document().clone();
        let own = own_text(text.to_plain_text()).trim_end().chars().count();
        // The subject of a forwarded mail belongs to that mail.
        let is_whole = text.to_plain_text().trim_end().chars().count() == own;
        text.select(own..text.len_chars());
        text.insert_text("");
        let subject = self.subject_field().filter(|_| is_whole);
        MailTemplate {
            subject: subject.map_or_else(String::new, |_| core.subject.clone()),
            body_text: text.to_plain_text().to_owned(),
            body_html: text.to_safe_html(),
            ..MailTemplate::default()
        }
    }

    /// Fills in what is known by now, such as the name of a recipient who was
    /// added after the template, and goes to the first gap that is left.
    /// Nothing is sent by that. Returns the subject field when the gap is there.
    fn fill_gaps(&mut self, cx: &mut Context<Self>) -> Option<FocusHandle> {
        let envelope = self.envelope(cx);
        let subject_field = self.subject_field();
        let core = self.core_mut();
        let values = core.template_values(&envelope);
        if subject_field.is_some() {
            core.subject = values.fill(&core.subject);
        }
        core.last_send_blocked = None;
        let open_subject = subject_field.filter(|_| !placeholders(&core.subject).is_empty());
        core.editor.update(cx, |editor, cx| {
            let known = values.known(own_text(editor.document().to_plain_text()));
            editor.with_document(|doc| doc.replace_all(&known), cx);
            if open_subject.is_some() {
                return;
            }
            editor.with_document(|doc| doc.set_cursor(0), cx);
            if !editor.go_to_gap(cx) {
                let end = own_text(editor.document().to_plain_text()).trim_end();
                let end = end.chars().count();
                editor.with_document(|doc| doc.set_cursor(end), cx);
            }
            editor.request_focus(cx);
        });
        cx.notify();
        open_subject
    }
}

impl<C: Composer> Templates for C {}

#[cfg(test)]
#[path = "templates_tests.rs"]
mod tests;
