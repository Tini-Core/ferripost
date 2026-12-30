//! The reader: loads a thread off the UI thread, fetches what is still on the
//! server, and answers clicks inside the mail.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{AppError, AppEvent, contained, span};
use ferripost_db::repos::{self, MailAction};
use ferripost_mail::mime::is_visible_attachment;
use ferripost_security::{InlineImage, ThreatLevel};
use gpui::{AppContext, Context};
use rusqlite::{Connection, OptionalExtension};

use crate::chrome::command_bar::ThreadState;
use crate::lists::Mbox;
use crate::reader::{
    AttachmentInfo, AttachmentSaveState, CryptoFormat, DecryptionState, DetailsLoadState,
    EmailSheet, EmailSheetEvent, EncryptionInfo, MailboxKind, MessageBoxEvent, MessageData,
    MessageDetails, ReaderEnv, Recipient, SignatureState, SuggestedTask,
};
use crate::shell::Shell;

use super::intake;
use super::invitations_wire::{MailCards, load_cards};
use super::unsubscribe_wire::newsletter_state;

/// Inline images of the mails read last; more would only cost memory.
const MAX_CACHED_IMAGE_MAILS: usize = 8;

fn recipient(value: repos::Recipient) -> Recipient {
    Recipient {
        name: value.name,
        address: value.address,
    }
}
/// Everything the look of an open thread depends on.
type ReaderLook = (
    crate::theme::Theme,
    crate::theme::Mode,
    ferripost_core::Language,
    Mbox,
);

/// The thread in the reader with the data that it was built from.
#[derive(PartialEq)]
pub(crate) struct ShownThread {
    key: String,
    subject: String,
    messages: Vec<MessageData>,
    look: ReaderLook,
}

/// The settings that decide about images from the internet.
#[derive(Clone, Copy)]
struct ImagePolicy {
    local_only: bool,
    remote_default: bool,
    verified_only: bool,
}

struct LoadedMessage {
    data: MessageData,
    seen: bool,
    /// The text is still on the server.
    text_missing: bool,
    has_inline_images: bool,
}

struct LoadedThread {
    subject: String,
    messages: Vec<LoadedMessage>,
    suggestion: Option<repos::ThreadTaskSuggestion>,
    has_saved_draft: bool,
    cards: Vec<MailCards>,
}

type InlineImages = Arc<HashMap<String, InlineImage>>;

/// The inline images of the mails read last.
#[derive(Default)]
pub(crate) struct InlineImageCache(Mutex<VecDeque<(i64, InlineImages)>>);

impl InlineImageCache {
    fn get(&self, message_id: i64) -> Option<InlineImages> {
        let mails = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        mails
            .iter()
            .find(|(id, _)| *id == message_id)
            .map(|(_, images)| Arc::clone(images))
    }

    fn insert(&self, message_id: i64, images: HashMap<String, InlineImage>) {
        let mut mails = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        mails.retain(|(id, _)| *id != message_id);
        mails.truncate(MAX_CACHED_IMAGE_MAILS - 1);
        mails.push_front((message_id, Arc::new(images)));
    }
}

/// The mail that is open for reading.
#[derive(Default)]
pub(crate) struct Reading {
    pub(super) load: Option<gpui::Task<()>>,
    /// What the reader shows, so a background refresh leaves it alone.
    shown: Option<ShownThread>,
    _events: Option<gpui::Subscription>,
    /// The thread that the user chose, so it counts as read once it is open.
    pub(super) read_on_open: Option<String>,
    /// The open thread that the user marked as unread again.
    pub(super) keep_unread: Option<String>,
    /// What was already requested from the server for the open thread.
    fetched_for: Option<(String, HashSet<i64>)>,
    inline_images: Arc<InlineImageCache>,
    /// Messages the decision model was already asked about.
    threat_checks: HashSet<i64>,
    /// The app crashed last time, so no mail opens until the user picks one.
    pub(super) after_crash: bool,
    /// The link that waits for "Open anyway".
    pub(super) suspicious_link: Option<String>,
}

impl Reading {
    /// The open conversation and the date of its newest email.
    pub(super) fn conversation(&self) -> Option<(&str, Option<i64>)> {
        let shown = self.shown.as_ref()?;
        let newest = shown.messages.iter().filter_map(|mail| mail.date).max();
        Some((&shown.key, newest))
    }

    pub(super) fn shown_thread(&self) -> Option<&str> {
        self.shown.as_ref().map(|shown| shown.key.as_str())
    }
}

impl Shell {
    pub(crate) fn open_thread(&mut self, key: String, cx: &mut Context<Self>) {
        if self.drafts.reply_thread() != Some(key.as_str()) {
            self.save_inline_reply_draft(cx);
        }
        let db = self.services.db().clone();
        let policy = {
            let s = &self.settings.read(cx).state;
            ImagePolicy {
                local_only: s.local_only,
                remote_default: !s.block_images,
                verified_only: s.verified_only,
            }
        };
        let key_for_read = key.clone();
        let read = cx.background_executor().spawn(async move {
            let _span = span("thread.load");
            // The mail on top opens by itself. If it crashed the app, no start
            // would work any more.
            contained(|| {
                db.read_err::<_, ferripost_db::DbError>(|conn| {
                    load_thread(conn, &key_for_read, policy)
                })
            })
        });
        self.reading.load = Some(cx.spawn(async move |shell, cx| {
            let result = read.await;
            let _ = shell.update(cx, |shell, cx| {
                let Some(Ok(thread)) = result else {
                    shell.paint_watch.failed();
                    shell.display_thread(String::new(), Vec::new(), cx);
                    shell.read_failed(cx);
                    return;
                };
                shell.show_loaded_thread(key, thread, cx);
            });
        }));
    }

    fn show_loaded_thread(&mut self, key: String, thread: LoadedThread, cx: &mut Context<Self>) {
        self.fetch_missing_content(&key, &thread);
        let complete = thread.messages.iter().all(|message| !message.text_missing);
        self.paint_watch.mail_loaded(complete);
        cx.notify();
        let strip_tracking = self.settings.read(cx).state.strip_tracking;
        let text_scale = self.state.read(cx).text_scale;
        let mut unread = Vec::new();
        let messages: Vec<MessageData> = thread
            .messages
            .into_iter()
            .map(|message| {
                if !message.seen {
                    unread.push(message.data.id);
                }
                let images = self.reading.inline_images.get(message.data.id);
                MessageData {
                    inline_cid_images: images.unwrap_or_default(),
                    strip_tracking,
                    text_scale,
                    ..message.data
                }
            })
            .collect();
        self.check_open_threats(&messages);
        // Every sync reloads the open thread. Its reply card moves
        // along, and nothing is rebuilt while nothing changed.
        let refreshed = self
            .reading
            .shown
            .as_ref()
            .is_some_and(|shown| shown.key == key);
        let shown = ShownThread {
            key: key.clone(),
            subject: thread.subject.clone(),
            messages: messages.clone(),
            look: self.reader_look(cx),
        };
        if self.reading.shown.as_ref() != Some(&shown) {
            let reply = refreshed
                .then(|| self.email_sheet.read(cx).reply_card())
                .flatten();
            self.display_thread(thread.subject, messages, cx);
            self.email_sheet
                .update(cx, |sheet, cx| sheet.set_reply_card(reply, cx));
            self.reading.shown = Some(shown);
        }
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_cards(thread.cards, cx));
        let suggested = thread.suggestion.map(|s| SuggestedTask {
            label: s.label,
            due: s.due,
            accepted: s.accepted,
        });
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_suggested_task(suggested, cx));
        self.show_summary(cx);
        let unsent = self.drafts.reopen.as_ref() == Some(&key);
        if refreshed && !unsent {
            // An open reply stays as the user left it.
        } else if thread.has_saved_draft || unsent {
            self.open_inline_reply_for_thread(&key, crate::composer::ReplyMode::Reply, cx);
        } else {
            self.drafts.reply = None;
        }
        let row = self
            .inbox_list
            .read(cx)
            .rows
            .iter()
            .find(|row| row.thread_key == key)
            .map(|row| ThreadState {
                unread: row.unread,
                flagged: row.flagged,
            });
        if let Some(thread) = row {
            self.command_bar.update(cx, |bar, cx| {
                bar.has_thread = true;
                bar.thread = thread;
                cx.notify();
            });
        }
        // The thread shown at startup stays unread; one the user chose is read.
        if !unread.is_empty()
            && self.reading.read_on_open.as_ref() == Some(&key)
            && self.reading.keep_unread.as_ref() != Some(&key)
        {
            self.act_on_messages(&unread, MailAction::MarkRead, cx);
        }
    }

    /// Fetches texts and inline images that are still on the server, once
    /// each time the thread is opened. The reader reloads when they arrive.
    fn fetch_missing_content(&mut self, key: &str, thread: &LoadedThread) {
        if self
            .reading
            .fetched_for
            .as_ref()
            .is_none_or(|(open, _)| open != key)
        {
            self.reading.fetched_for = Some((key.to_owned(), HashSet::new()));
        }
        let Some((_, requested)) = &mut self.reading.fetched_for else {
            return;
        };
        let mut texts = Vec::new();
        let mut images = Vec::new();
        for message in &thread.messages {
            let id = message.data.id;
            if message.text_missing {
                if requested.insert(id) {
                    texts.push(id);
                }
            } else if message.has_inline_images
                && self.reading.inline_images.get(id).is_none()
                && requested.insert(-id)
            {
                images.push(id);
            }
        }
        let Some(runtime) = self
            .services
            .tokio()
            .filter(|_| !(texts.is_empty() && images.is_empty()))
        else {
            return;
        };
        let services = Arc::clone(&self.services);
        let cache = Arc::clone(&self.reading.inline_images);
        runtime.spawn(async move {
            {
                let _span = span("mail.fetch");
                intake::load_missing_bodies(&services, &texts).await;
            }
            for id in images {
                if let Ok(found) = intake::load_inline_images(&services, id).await {
                    cache.insert(id, found);
                    services.events().publish(AppEvent::AnnotationsChanged);
                }
            }
        });
    }

    /// Mail that could not be opened so far may be readable with a new key.
    pub(crate) fn retry_undecrypted_mail(&mut self, cx: &mut Context<Self>) {
        let queued = self.services.db().write_err(repos::retry_undecrypted_mail);
        match queued {
            Ok(0) => {}
            Ok(_) => {
                self.reading.fetched_for = None;
                self.sync_now(cx);
            }
            Err(_) => self.save_failed(cx),
        }
    }

    /// Asks where to save an attachment, then fetches and writes it.
    pub(super) fn save_attachment(&mut self, message: usize, id: i64, cx: &mut Context<Self>) {
        let Some(runtime) = self.services.tokio() else {
            return;
        };
        let name = self.services.db().read(|conn| {
            Ok(conn.query_row(
                "SELECT filename FROM attachments WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )?)
        });
        let Ok(name) = name else {
            self.read_failed(cx);
            return;
        };
        let name = ferripost_mail::mime::sanitize_filename(name.as_deref(), "attachment");
        let target =
            cx.prompt_for_new_path(&super::keys_wire::home_folder("Downloads"), Some(&name));
        let services = Arc::clone(&self.services);
        let sheet = self.email_sheet.downgrade();
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(path))) = target.await else {
                return;
            };
            let mark = |state, cx: &mut gpui::AsyncApp| {
                let _ = sheet.update(cx, |sheet, cx| {
                    sheet.set_attachment_state(message, id, state, cx);
                });
            };
            mark(AttachmentSaveState::Saving, cx);
            let saved = runtime
                .spawn(async move {
                    let (_, content) = intake::load_attachment(&services, id).await?;
                    tokio::fs::write(&path, content)
                        .await
                        .map_err(|_| AppError::Unavailable)
                })
                .await;
            let (state, text) = if matches!(saved, Ok(Ok(()))) {
                (
                    AttachmentSaveState::Saved,
                    StringKey::MailAttachmentSavedToast,
                )
            } else {
                (
                    AttachmentSaveState::Failed,
                    StringKey::MailAttachmentSaveFailed,
                )
            };
            mark(state, cx);
            let _ = shell.update(cx, |shell, cx| {
                let lang = shell.state.read(cx).language;
                let now = chrono::Local::now().timestamp_millis();
                shell.push_info_toast(fmt(lang, text, &[("filename", &name)]), now, cx);
            });
        })
        .detach();
    }

    fn reader_look(&self, cx: &gpui::App) -> ReaderLook {
        let state = self.state.read(cx);
        let mailbox = self.inbox_list.read(cx).mbox;
        (state.theme, state.mode, state.language, mailbox)
    }

    /// When the local rules find an open mail suspicious, the decision model
    /// gives a second opinion, once per mail.
    fn check_open_threats(&mut self, messages: &[MessageData]) {
        let open: Vec<i64> = messages
            .iter()
            .filter(|message| {
                message.threat.as_ref().is_some_and(|threat| {
                    threat.needs_model_check()
                        && (threat.phishing.level != ThreatLevel::Clear
                            || threat.spam.level != ThreatLevel::Clear)
                })
            })
            .map(|message| message.id)
            .filter(|id| self.reading.threat_checks.insert(*id))
            .collect();
        let Some(runtime) = self.services.tokio().filter(|_| !open.is_empty()) else {
            return;
        };
        let services = Arc::clone(&self.services);
        runtime.spawn(async move {
            let cancel = tokio_util::sync::CancellationToken::new();
            let mut changed = false;
            for id in open {
                let now = chrono::Local::now().timestamp_millis();
                // Without an answer the verdict of the rules stands.
                changed |= services
                    .ai_queue()
                    .check_threats(id, now, &cancel)
                    .await
                    .unwrap_or(false);
            }
            if changed {
                services.events().publish(AppEvent::AnnotationsChanged);
            }
        });
    }

    pub(crate) fn display_thread(
        &mut self,
        subject: String,
        messages: Vec<MessageData>,
        cx: &mut Context<Self>,
    ) {
        self.reading.shown = None;
        let state = self.state.read(cx);
        let env = ReaderEnv::new(state.theme, state.mode, state.language);
        let mbox = match self.inbox_list.read(cx).mbox {
            Mbox::Inbox => MailboxKind::Inbox,
            Mbox::Sent => MailboxKind::Sent,
            Mbox::Spam => MailboxKind::Spam,
            Mbox::Snoozed => MailboxKind::Snoozed,
        };
        let list = self.inbox_list.read(cx);
        let empty_note = if self.reading.after_crash && !list.rows.is_empty() {
            Some(StringKey::ChooseMail)
        } else {
            // A chosen mail without content is one that could not be shown.
            list.selected_key.as_ref().map(|_| StringKey::MailNotShown)
        };
        let sheet = cx.new(|cx| {
            let mut s = EmailSheet::new(env, subject, messages, cx);
            s.set_mailbox(mbox, cx);
            s.set_empty_note(empty_note);
            s
        });
        self.reading._events = Some(cx.subscribe(
            &sheet,
            |shell, _, event: &EmailSheetEvent, cx| match event {
                EmailSheetEvent::Message(_, MessageBoxEvent::AllowSender(addr)) => {
                    let key = format!("images.allow.{}", addr.trim().to_lowercase());
                    let stored = shell
                        .services
                        .db()
                        .write(|tx| repos::set_setting(tx, &key, "1"));
                    if stored.is_err() {
                        shell.save_failed(cx);
                    }
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.open_thread(selected, cx);
                    }
                }
                EmailSheetEvent::Message(_, MessageBoxEvent::MoveToJunk) => {
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.report_spam(&[selected], cx);
                    }
                }
                EmailSheetEvent::NotSpam => {
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.stage_removal(&[selected], MailAction::NotSpam, cx);
                    }
                }
                EmailSheetEvent::WakeNow => {
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.wake_threads(&[selected], cx);
                    }
                }
                EmailSheetEvent::AddTask => {
                    shell.decide_thread_task_suggestion(true, cx);
                }
                EmailSheetEvent::DismissTask => {
                    shell.decide_thread_task_suggestion(false, cx);
                }
                EmailSheetEvent::Summarize => {
                    if let Some(selected) = shell.inbox_list.read(cx).selected_key.clone() {
                        shell.summarize(&selected, cx);
                    }
                }
                EmailSheetEvent::CloseSummary => shell.close_summary(cx),
                EmailSheetEvent::Message(message, MessageBoxEvent::AttachmentOpen(id)) => {
                    shell.preview_attachment(*message, *id, cx)
                }
                EmailSheetEvent::Message(message, MessageBoxEvent::AttachmentSave(id)) => {
                    shell.save_attachment(*message, *id, cx)
                }
                EmailSheetEvent::Message(_, MessageBoxEvent::Invitation(event)) => {
                    shell.on_invitation_event(event, cx);
                }
                EmailSheetEvent::Message(_, MessageBoxEvent::Suggestion(id, action)) => {
                    shell.on_suggestion_action(*id, *action, cx);
                }
                EmailSheetEvent::Message(_, MessageBoxEvent::Unsubscribe(id)) => {
                    shell.ask_to_unsubscribe(*id, cx);
                }
            },
        ));
        self.email_sheet = sheet;
        cx.notify();
    }
}

/// Where a saved attachment goes unless the user picks another place.
/// Reads a thread with everything the reader shows.
fn load_thread(
    conn: &Connection,
    key: &str,
    policy: ImagePolicy,
) -> Result<LoadedThread, ferripost_db::DbError> {
    let trusted = repos::thread_authserv_ids(conn, key)?;
    let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();
    let rows = repos::get_thread_messages(
        conn,
        key,
        policy.local_only,
        policy.remote_default,
        policy.verified_only,
        &trusted,
    )?;
    let subject = rows
        .last()
        .and_then(|row| row.subject.clone())
        .unwrap_or_default();
    let messages = rows
        .into_iter()
        .map(|row| load_message(conn, row))
        .collect::<Result<Vec<LoadedMessage>, _>>()?;
    let ids = messages.iter().map(|message| message.data.id);
    Ok(LoadedThread {
        subject,
        cards: load_cards(conn, ids, chrono::Local::now().timestamp_millis()),
        messages,
        suggestion: repos::get_thread_task_suggestion(conn, key)?,
        has_saved_draft: repos::get_draft(conn, key)?.is_some(),
    })
}

fn load_message(
    conn: &Connection,
    row: repos::ThreadMessageDetail,
) -> Result<LoadedMessage, ferripost_db::DbError> {
    let headers = repos::get_message_header_details(conn, row.id)?;
    let (message_id, received_at, size, in_inbox, has_attachments) = conn.query_row(
        "SELECT m.message_id, m.internal_date, m.size, coalesce(f.special_use = '\\Inbox', 0),
                coalesce(m.has_attachments, 0)
         FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1",
        [row.id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let attachments = visible_attachments(conn, row.id, row.body_html.as_deref())?;
    let to: Vec<Recipient> = row.to.into_iter().map(recipient).collect();
    let cc: Vec<Recipient> = row.cc.into_iter().map(recipient).collect();
    let mut details = MessageDetails {
        from: row
            .from_addr
            .iter()
            .map(|address| Recipient {
                name: row.from_name.clone(),
                address: address.clone(),
            })
            .collect(),
        to: to.clone(),
        cc: cc.clone(),
        reply_to: row.reply_to.into_iter().map(recipient).collect(),
        subject: row.subject,
        date: row.date,
        received_at,
        size,
        message_id,
        load_state: if row.body_state == "none" {
            DetailsLoadState::Loading
        } else {
            DetailsLoadState::Unavailable
        },
        ..Default::default()
    };
    if let Some(headers) = headers {
        let people = |json: &str| {
            let list = serde_json::from_str::<Vec<repos::Recipient>>(json).unwrap_or_default();
            list.into_iter().map(recipient).collect()
        };
        details.sender = people(&headers.sender_json);
        details.bcc = people(&headers.bcc_json);
        details.evidence =
            repos::delivery_evidence(&headers.raw_headers, headers.raw_headers_truncated);
        details.raw_headers = headers.raw_headers;
        details.raw_headers_truncated = headers.raw_headers_truncated;
        details.load_state = DetailsLoadState::Loaded;
    }
    Ok(LoadedMessage {
        seen: row.seen,
        text_missing: row.body_state == "none",
        has_inline_images: intake::has_inline_images(conn, row.id)?,
        data: MessageData {
            id: row.id,
            from_name: row.from_name,
            from_addr: row.from_addr,
            to,
            cc,
            date: row.date,
            body_text: row.body_text,
            body_html: row.body_html,
            attachments_pending: has_attachments
                && attachments.is_empty()
                && row.body_state == "none",
            attachments,
            encryption: encryption_info(conn, row.id)?,
            threat: ferripost_security::threat_assessment(conn, row.id)?,
            in_inbox,
            newsletter: newsletter_state(conn, row.id)?,
            details: Some(details),
            remote_images_allowed: row.remote_images_allowed,
            sender_domain_verified: row.sender_domain_verified,
            e2e_encrypted: row.e2e_encrypted,
            ..Default::default()
        },
    })
}

/// The attachments to list; images shown inside the text are left out.
fn visible_attachments(
    conn: &Connection,
    message_id: i64,
    html: Option<&str>,
) -> rusqlite::Result<Vec<AttachmentInfo>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, filename, mime_type, size, content_id FROM attachments
         WHERE message_id = ?1 ORDER BY id",
    )?;
    let mut rows = stmt.query([message_id])?;
    let mut visible = Vec::new();
    while let Some(row) = rows.next()? {
        let attachment = AttachmentInfo {
            id: row.get(0)?,
            filename: row.get(1)?,
            mime_type: row.get(2)?,
            size: row.get(3)?,
        };
        let content_id: Option<String> = row.get(4)?;
        if is_visible_attachment(
            attachment.mime_type.as_deref(),
            attachment.filename.as_deref(),
            content_id.as_deref(),
            html,
        ) {
            visible.push(attachment);
        }
    }
    Ok(visible)
}

/// What is known about the encryption and signature of a mail.
fn encryption_info(conn: &Connection, message_id: i64) -> rusqlite::Result<Option<EncryptionInfo>> {
    conn.query_row(
        "SELECT format, encrypted, decryption, signature, signer_fingerprint, signer_address
         FROM message_security WHERE message_id = ?1",
        [message_id],
        |row| {
            Ok(EncryptionInfo {
                format: match row.get_ref(0)?.as_str()? {
                    "smime" => CryptoFormat::Smime,
                    "inline" => CryptoFormat::Inline,
                    _ => CryptoFormat::PgpMime,
                },
                encrypted: row.get(1)?,
                decryption: match row.get_ref(2)?.as_str()? {
                    "ok" => DecryptionState::Ok,
                    "failed" => DecryptionState::Failed,
                    _ => DecryptionState::None,
                },
                signature: match row.get_ref(3)?.as_str()? {
                    "valid" => SignatureState::Valid,
                    "invalid" => SignatureState::Invalid,
                    "unknown_key" => SignatureState::UnknownKey,
                    "mismatch" => SignatureState::Mismatch,
                    _ => SignatureState::None,
                },
                signer_fingerprint: row.get(4)?,
                signer_address: row.get(5)?,
                pq: false,
            })
        },
    )
    .optional()
}
