//! Ferris writes in the composers: new mail, replies and follow-ups.
//!
//! All three have a [`FerrisBar`] above their editor. The bar asks and shows
//! the result; this module picks the model and streams its text to the bar.
//! The same places take dictation, for the mail and for the note to Ferris.

use std::sync::Arc;
use std::time::Duration;

use ferripost_ai::drafts::{DraftEngine, DraftEvent, DraftRequest, DraftTask, stored_profile};
use ferripost_dav::itip;
use ferripost_db::repos;
use gpui::{App, Context, Entity, WeakEntity};
use rusqlite::Connection;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::rail_wire::voice_note;
use crate::composer::{
    Composer, DictationStrip, FerrisBar, FerrisBarEvent, FerrisNoteStore, ReplyMode, RichEditorView,
};
use crate::shell::{Shell, ShellView};

const DRAFT_SAVE_DELAY: Duration = Duration::from_millis(600);

/// A place where mail is written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Desk {
    NewMail,
    Reply,
    FollowUp,
}

struct DeskParts {
    bar: Entity<FerrisBar>,
    editor: Entity<RichEditorView>,
    dictation: Entity<DictationStrip>,
}

impl DeskParts {
    fn of(composer: &impl Composer) -> Self {
        Self {
            bar: composer.ferris_bar(),
            editor: composer.editor(),
            dictation: composer.dictation(),
        }
    }
}

/// The text that is being written. Dropping it stops the model.
pub(crate) struct FerrisWriting {
    bar: WeakEntity<FerrisBar>,
    _task: gpui::Task<()>,
}

impl Shell {
    fn desk_parts(&self, desk: Desk, cx: &App) -> Option<DeskParts> {
        Some(match desk {
            Desk::NewMail => DeskParts::of(self.compose_sheet.read(cx)),
            Desk::Reply => {
                let card = self.email_sheet.read(cx).reply_card()?;
                DeskParts::of(card.read(cx))
            }
            Desk::FollowUp => {
                let sheet = self.waiting_sheet.read(cx);
                sheet.current_item()?;
                DeskParts {
                    bar: sheet.ferris_bar(),
                    editor: sheet.editor(),
                    dictation: sheet.dictation(),
                }
            }
        })
    }

    /// Where the user writes in this view. In the inbox the reply to the open
    /// conversation is opened when needed.
    fn current_desk(&mut self, cx: &mut Context<Self>) -> Option<(Desk, DeskParts)> {
        let desk = match self.view(cx) {
            ShellView::Compose => Desk::NewMail,
            ShellView::Waiting => Desk::FollowUp,
            ShellView::Inbox => {
                if self.email_sheet.read(cx).reply_card().is_none() {
                    let key = self.inbox_selection(cx)?;
                    self.open_inline_reply_for_thread(&key, ReplyMode::Reply, cx);
                }
                Desk::Reply
            }
            _ => return None,
        };
        Some((desk, self.desk_parts(desk, cx)?))
    }

    pub(crate) fn desk_in_front(&mut self, cx: &mut Context<Self>) -> Option<Desk> {
        self.current_desk(cx).map(|(desk, _)| desk)
    }

    /// Returns whether Ferris was writing.
    pub(crate) fn stop_ferris_writing(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(writing) = self.assistant.writing.take() else {
            return false;
        };
        let _ = writing.bar.update(cx, |bar, cx| bar.stop(cx));
        true
    }

    pub(crate) fn stop_ferris_writing_new_mail(&mut self, cx: &mut Context<Self>) {
        let bar = self.compose_sheet.read(cx).ferris_bar().downgrade();
        let writing = self.assistant.writing.as_ref();
        if writing.is_some_and(|writing| writing.bar == bar) {
            self.stop_ferris_writing(cx);
        }
    }

    /// ⌘J: to the note for Ferris.
    pub(crate) fn focus_ferris_note(&mut self, cx: &mut Context<Self>) {
        if let Some((_, parts)) = self.current_desk(cx) {
            FerrisNoteStore::shared(cx).update(cx, |store, _| store.request_focus());
            parts.bar.update(cx, |_, cx| cx.notify());
        }
    }

    /// Ferris writes a reply right away, or another one.
    pub(crate) fn redraft_reply(&mut self, cx: &mut Context<Self>) {
        if let Some((_, parts)) = self.current_desk(cx) {
            parts.bar.update(cx, |bar, cx| bar.redraft(cx));
        }
    }

    /// ⌘D: starts or ends the dictation of the mail.
    pub(crate) fn dictate_mail(&mut self, cx: &mut Context<Self>) {
        let Some((_, parts)) = self.current_desk(cx) else {
            return;
        };
        if parts.bar.read(cx).is_busy() {
            return;
        }
        let strip = parts.dictation.clone();
        self.dictate(parts.dictation, cx, move |text, cx| {
            let before = parts.editor.read(cx).document().clone();
            parts.editor.update(cx, |editor, cx| {
                editor.append_paragraph(text, cx);
                editor.request_focus(cx);
            });
            strip.update(cx, |strip, cx| {
                strip.show_inserted(parts.editor, before, cx)
            });
        });
    }

    pub(crate) fn handle_ferris_bar(
        &mut self,
        desk: Desk,
        event: &FerrisBarEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(parts) = self.desk_parts(desk, cx) else {
            return;
        };
        match event {
            FerrisBarEvent::Ask { note, draft } => {
                if let Some(task) = self.draft_task(desk, cx) {
                    let voice = self.voice_of(&task);
                    parts.bar.update(cx, |bar, _| bar.set_voice(voice));
                    let request = DraftRequest {
                        task,
                        note: note.clone(),
                        draft: draft.clone(),
                    };
                    self.ferris_write(parts, request, cx);
                }
            }
            FerrisBarEvent::Stopped => self.assistant.writing = None,
            FerrisBarEvent::TextChanged => {
                if desk == Desk::FollowUp {
                    self.keep_follow_up_draft(cx);
                }
            }
            FerrisBarEvent::DictateRequested => {
                let bar = parts.bar;
                if bar.read(cx).is_busy() {
                    return;
                }
                let strip = bar.read(cx).dictation();
                self.dictate(strip, cx, move |text, cx| {
                    bar.update(cx, |bar, cx| bar.append_to_note(text, cx));
                });
            }
        }
    }

    /// Whose style the text gets, with what is known about it.
    fn voice_of(&self, task: &DraftTask) -> String {
        let account = match task {
            DraftTask::New { account_id, .. } | DraftTask::Sample { account_id } => {
                Some(*account_id)
            }
            DraftTask::Reply { .. } => self.drafts.reply.as_ref().map(|reply| reply.account_id),
            DraftTask::FollowUp { message_id } => self
                .services
                .db()
                .read(|conn| {
                    let sql = "SELECT account_id FROM messages WHERE id = ?1";
                    Ok(conn.query_row(sql, [message_id], |row| row.get(0))?)
                })
                .ok(),
        };
        let Some(account) = self.accounts.iter().find(|a| Some(a.id) == account) else {
            return String::new();
        };
        let style = self
            .services
            .db()
            .read(|conn| Ok(stored_profile(conn, account.id)))
            .ok()
            .flatten();
        let name = Some(&account.account_name).filter(|name| !name.is_empty());
        voice_note(name.unwrap_or(&account.email), style.as_ref())
    }

    fn draft_task(&self, desk: Desk, cx: &App) -> Option<DraftTask> {
        Some(match desk {
            Desk::NewMail => {
                let sheet = self.compose_sheet.read(cx);
                DraftTask::New {
                    account_id: sheet.from_picker().read(cx).selected_id()?,
                    to: sheet.to_addresses(cx),
                    subject: sheet.subject().to_owned(),
                }
            }
            Desk::Reply => DraftTask::Reply {
                thread_key: self.drafts.reply_thread()?.to_owned(),
            },
            Desk::FollowUp => DraftTask::FollowUp {
                message_id: self.waiting_sheet.read(cx).current_item()?.message_id,
            },
        })
    }

    /// Saves everything that is being written, once typing pauses.
    pub(crate) fn schedule_draft_save(&mut self, cx: &mut Context<Self>) {
        self.drafts.save = Some(cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(DRAFT_SAVE_DELAY).await;
            let _ = shell.update(cx, |shell, cx| shell.save_drafts(cx));
        }));
    }

    pub(crate) fn save_drafts(&mut self, cx: &mut Context<Self>) {
        self.drafts.save = None;
        // Half a text is no draft. The finished one comes back here.
        if self.assistant.writing.is_none() {
            let _ = self.save_compose_draft(cx);
            let _ = self.save_inline_reply_draft(cx);
            self.keep_follow_up_draft(cx);
        }
    }

    pub(crate) fn keep_follow_up_draft(&mut self, cx: &mut Context<Self>) {
        let sheet = self.waiting_sheet.read(cx);
        let Some(id) = sheet.current_item().map(|item| item.message_id) else {
            return;
        };
        let text = sheet.draft_text(cx);
        let saved = self
            .services
            .db()
            .write(|tx| repos::cache_nudge_draft(tx, id, &text));
        if saved.is_err() {
            self.save_failed(cx);
        }
    }

    /// Writes with the chosen model, or says why it can't.
    pub(super) fn draft_engine(&mut self, cx: &mut Context<Self>) -> Option<DraftEngine> {
        let model = self.drafting_model(cx)?;
        Some(DraftEngine::new(
            self.services.db().clone(),
            model,
            self.services.ai_registry().ai_policy_gate(),
            Arc::new(busy_times),
        ))
    }

    fn ferris_write(&mut self, parts: DeskParts, request: DraftRequest, cx: &mut Context<Self>) {
        let engine = self.draft_engine(cx).zip(self.services.tokio());
        let Some((engine, runtime)) = engine else {
            return;
        };
        // Only one text at a time: an unfinished one elsewhere stops.
        self.stop_ferris_writing(cx);
        let bar = parts.bar;
        bar.update(cx, |bar, cx| bar.begin(cx));

        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let work = runtime.spawn(async move {
            let mut on_event = |event| {
                let _ = tx.send(event);
            };
            engine.write(&request, &mut on_event, &cancel).await
        });

        let slot = bar.read(cx).slot().to_owned();
        let target = bar.downgrade();
        let sheet = self.compose_sheet.downgrade();
        let task = cx.spawn(async move |shell, cx| {
            let _guard = guard;
            let mut text = String::new();
            while let Some(first) = rx.recv().await {
                let mut subject = None;
                let mut thinking = false;
                let before = text.len();
                // Everything that is there already is shown in one go.
                let mut next = Some(first);
                while let Some(event) = next {
                    match event {
                        DraftEvent::Thinking => thinking = true,
                        DraftEvent::Subject(found) => subject = Some(found),
                        DraftEvent::Text(part) => text.push_str(&part),
                    }
                    next = rx.try_recv().ok();
                }
                let shown = target.update(cx, |bar, cx| {
                    if bar.slot() != slot {
                        return false;
                    }
                    if thinking {
                        bar.show_thinking(cx);
                    }
                    if text.len() > before {
                        bar.show_text(&text, cx);
                    }
                    true
                });
                // The composer moved on to another mail.
                if !matches!(shown, Ok(true)) {
                    return;
                }
                if let Some(subject) = subject {
                    let _ = sheet.update(cx, |sheet, cx| {
                        if sheet.subject().trim().is_empty() {
                            sheet.set_subject(&subject, cx);
                        }
                    });
                }
            }
            let success = matches!(work.await, Ok(Ok(())));
            let _ = target.update(cx, |bar, cx| {
                if bar.slot() == slot {
                    if success {
                        bar.show_text(text.trim_end(), cx);
                    }
                    bar.finish(success, cx);
                }
            });
            let _ = shell.update(cx, |shell, _| shell.assistant.writing = None);
        });
        self.assistant.writing = Some(FerrisWriting {
            bar: bar.downgrade(),
            _task: task,
        });
    }
}

/// When the user is busy, for free times in a draft.
fn busy_times(conn: &Connection, start: i64, end: i64) -> Vec<(i64, i64)> {
    let mine = itip::my_addresses(conn).unwrap_or_default();
    let input = itip::SelfBusyInput {
        range_start: start,
        range_end: end,
        exclude_object_id: None,
    };
    itip::self_busy(conn, &input, &mine)
        .unwrap_or_default()
        .into_iter()
        .map(|busy| (busy.start_utc, busy.end_utc))
        .collect()
}
