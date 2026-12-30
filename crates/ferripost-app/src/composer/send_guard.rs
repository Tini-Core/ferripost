//! The checks between the Send key and the outbox.
//!
//! Some findings refuse the mail. Others ask once whether it is meant that
//! way: pressing Send again confirms exactly the question that was asked.

use std::time::{Duration, Instant};

use ferripost_core::UnusualRecipient;

use super::outgoing::SendBlocker;
use super::send_state::mentions_attachment;

/// A second press sooner than this is a held key or a double click, not an
/// answer.
pub(crate) const CONFIRM_DELAY: Duration = Duration::from_millis(700);

/// What the checks look at.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MailCheck<'a> {
    pub(crate) addressed: bool,
    /// An address field holds text that is no address.
    pub(crate) half_typed: bool,
    /// Ferris is still writing, or speech is still turned into text.
    pub(crate) busy: bool,
    pub(crate) encryption_blocks: bool,
    pub(crate) subject: &'a str,
    pub(crate) text: &'a str,
    pub(crate) has_files: bool,
    pub(crate) note_unused: bool,
    pub(crate) unusual: &'a [UnusualRecipient],
    /// The address that took the place of the one the mail was written as.
    pub(crate) other_sender: Option<&'a str>,
    /// Placeholders that nobody filled in.
    pub(crate) gaps: &'a [String],
}

impl MailCheck<'_> {
    fn refusal(&self) -> Option<SendBlocker> {
        [
            (self.busy, SendBlocker::StillWriting),
            (self.half_typed, SendBlocker::HalfTypedAddress),
            (!self.addressed, SendBlocker::NoRecipient),
            (self.encryption_blocks, SendBlocker::EncryptionBlocked),
        ]
        .into_iter()
        .find_map(|(found, blocker)| found.then_some(blocker))
    }

    fn questions(&self) -> impl Iterator<Item = SendBlocker> {
        let empty = self.text.trim().is_empty() && !self.has_files;
        let unusual = self.unusual.iter().cloned();
        let others = [
            (empty, SendBlocker::EmptyText),
            (self.subject.trim().is_empty(), SendBlocker::EmptySubject),
            (
                !self.has_files && mentions_attachment(self.text),
                SendBlocker::AttachmentMentioned,
            ),
            (self.note_unused, SendBlocker::UnusedFerrisNote),
        ]
        .into_iter()
        .filter_map(|(found, blocker)| found.then_some(blocker));
        let gaps = (!self.gaps.is_empty()).then(|| self.gaps.to_vec());
        let gaps = gaps.map(SendBlocker::OpenPlaceholders).into_iter();
        let sender = self.other_sender.map(str::to_owned);
        let sender = sender.map(SendBlocker::OtherSender).into_iter();
        sender
            .chain(unusual.map(SendBlocker::UnusualRecipient))
            .chain(gaps)
            .chain(others)
    }
}

/// Remembers what the user was asked and has confirmed.
#[derive(Debug, Default)]
pub(crate) struct SendGuard {
    asked: Option<(SendBlocker, Instant)>,
    confirmed: Vec<SendBlocker>,
}

impl SendGuard {
    /// The reason to hold the mail back, if any.
    pub(crate) fn check(&mut self, mail: &MailCheck<'_>, now: Instant) -> Option<SendBlocker> {
        if let Some(refusal) = mail.refusal() {
            self.asked = None;
            return Some(refusal);
        }
        for question in mail.questions() {
            if self.confirmed.contains(&question) {
                continue;
            }
            match &self.asked {
                Some((asked, at)) if *asked == question && now - *at >= CONFIRM_DELAY => {
                    self.confirmed.push(question);
                    self.asked = None;
                }
                // A held key keeps asking for as long as it is held.
                _ => {
                    self.asked = Some((question.clone(), now));
                    return Some(question);
                }
            }
        }
        None
    }

    /// The button beside the question was pressed.
    pub(crate) fn confirm(&mut self) {
        self.confirmed
            .extend(self.asked.take().map(|(question, _)| question));
    }

    /// The question was dismissed, or another mail begins.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FINE: MailCheck<'static> = MailCheck {
        addressed: true,
        half_typed: false,
        busy: false,
        encryption_blocks: false,
        subject: "Plan",
        text: "Hello",
        has_files: false,
        note_unused: false,
        unusual: &[],
        other_sender: None,
        gaps: &[],
    };

    /// Every combination of findings, with every sequence of quick and slow
    /// presses up to a length: nothing goes out unless each question was
    /// answered by a press of its own after the delay.
    #[test]
    fn nothing_goes_out_without_an_answer_to_every_question() {
        let lookalike = [UnusualRecipient::LooksLike {
            address: "lena@orchrad.example".to_owned(),
            known: "lena@orchard.example".to_owned(),
        }];
        let gaps = ["{first name}".to_owned()];
        for bits in 0..2048_u32 {
            let on = |bit: u32| bits & (1 << bit) != 0;
            let mail = MailCheck {
                addressed: !on(0),
                half_typed: on(1),
                busy: on(2),
                encryption_blocks: on(3),
                subject: if on(4) { " " } else { "Plan" },
                text: match (on(5), on(6)) {
                    (true, _) => " ",
                    (false, true) => "see attachment",
                    (false, false) => "Hello",
                },
                has_files: false,
                note_unused: on(7),
                unusual: if on(8) { &lookalike } else { &[] },
                other_sender: on(9).then_some("nils@linden.example"),
                gaps: if on(10) { &gaps } else { &[] },
            };
            let refused = mail.refusal().is_some();
            let questions = mail.questions().count();
            for presses in 0..128_u32 {
                let (mut guard, mut now, mut slow) = (SendGuard::default(), Instant::now(), 0);
                let mut out = guard.check(&mail, now).is_none();
                for press in 0..7 {
                    if out {
                        break;
                    }
                    let waits = presses & (1 << press) != 0;
                    slow += usize::from(waits);
                    now += if waits {
                        CONFIRM_DELAY
                    } else {
                        CONFIRM_DELAY / 20
                    };
                    out = guard.check(&mail, now).is_none();
                }
                assert_eq!(out, !refused && slow >= questions, "{mail:?} {presses:b}");
            }
        }
    }

    #[test]
    fn an_answer_about_one_recipient_does_not_cover_the_next() {
        let now = Instant::now();
        let mut guard = SendGuard::default();
        let found = |addresses: &[&str]| {
            [UnusualRecipient::NewTogether {
                addresses: addresses.iter().map(|a| (*a).to_owned()).collect(),
                company: "linden.example".to_owned(),
            }]
        };
        let (one, two) = (
            found(&["tom@orchard.example"]),
            found(&["tom@orchard.example", "kim@northwind.example"]),
        );
        let mail = |unusual| MailCheck { unusual, ..FINE };
        let asks =
            |found: &[UnusualRecipient; 1]| Some(SendBlocker::UnusualRecipient(found[0].clone()));
        assert_eq!(guard.check(&mail(&one), now), asks(&one));
        guard.confirm();
        assert_eq!(guard.check(&mail(&one), now), None);
        assert_eq!(guard.check(&mail(&two), now), asks(&two));
    }

    #[test]
    fn an_answer_counts_for_its_question_only() {
        let now = Instant::now();
        let mut guard = SendGuard::default();
        let no_subject = MailCheck {
            subject: "",
            ..FINE
        };
        assert_eq!(guard.check(&FINE, now), None);
        assert_eq!(
            guard.check(&no_subject, now),
            Some(SendBlocker::EmptySubject)
        );
        // The mail changed while the question was open.
        let empty = MailCheck { text: "", ..FINE };
        let later = now + CONFIRM_DELAY;
        assert_eq!(guard.check(&empty, later), Some(SendBlocker::EmptyText));
        guard.confirm();
        assert_eq!(guard.check(&empty, later), None);
        assert_eq!(
            guard.check(&no_subject, later),
            Some(SendBlocker::EmptySubject)
        );
        guard.reset();
        assert_eq!(guard.check(&empty, later), Some(SendBlocker::EmptyText));
    }
}
