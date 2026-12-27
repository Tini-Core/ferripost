//! Compose wiring: opening, keeping and discarding the new mail, forwarding
//! and the signature of the chosen account. `sending` takes over on Send.

use ferripost_core::AppError;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos;
use gpui::{Context, Entity};

use super::draft_store;
use super::ferris_writes::Desk;
use super::sending::SendDesk;
use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::composer::{
    AddRejection, AttachProblem, Composer, ComposerEvent, ComposerPhase, NEW_MESSAGE_SLOT,
    OfferedFiles, RecipientField, RestoredDraft, read_offered,
};
use crate::shell::{Shell, ShellView};

/// How long a mail that made room for another one is offered back.
const BRING_BACK_MS: i64 = 10_000;
/// The warning that a draft can't be stored. It is shown once.
const UNSAVED_TOAST: u64 = 3;

impl Shell {
    pub(crate) fn connect_compose(&mut self, cx: &mut Context<Self>) {
        let editor = self.compose_sheet.read(cx).editor();
        cx.observe(&editor, |shell, _, cx| shell.schedule_draft_save(cx))
            .detach();
        cx.observe(&self.compose_sheet, |shell, _, cx| {
            shell.schedule_draft_save(cx)
        })
        .detach();
        cx.subscribe(&self.compose_sheet, |shell, sheet, event, cx| {
            shell.handle_composer(sheet, Desk::NewMail, NEW_MESSAGE_SLOT, event, cx);
        })
        .detach();
        for field in [RecipientField::To, RecipientField::Cc, RecipientField::Bcc] {
            let field = self.compose_sheet.read(cx).recipient_input(field);
            cx.observe(&field, |shell, _, cx| shell.schedule_draft_save(cx))
                .detach();
        }
        self.connect_new_mail_recipients(cx);
    }

    /// Does what a composer asks for. `key` is where its draft lies.
    pub(crate) fn handle_composer<C: Composer>(
        &mut self,
        composer: Entity<C>,
        desk: Desk,
        key: &str,
        event: &ComposerEvent,
        cx: &mut Context<Self>,
    ) where
        SendDesk: From<Entity<C>>,
    {
        match event {
            ComposerEvent::PickAttachments => {
                match self.pick_attachments(composer.read(cx).attachments()) {
                    Ok(files) => {
                        composer.update(cx, |composer, cx| composer.add_attachments(files, cx));
                    }
                    Err(AppError::Cancelled) => {}
                    Err(_) => self.toast_key(StringKey::ComposeAttachFailed, cx),
                }
            }
            ComposerEvent::AttachFiles(files) => {
                let existing = composer.read(cx).attachments().to_vec();
                let files = self.read_files(&existing, files.clone(), cx);
                composer.update(cx, |composer, cx| composer.add_attachments(files, cx));
            }
            ComposerEvent::Send(draft) => self.send_draft(composer.into(), (**draft).clone(), cx),
            ComposerEvent::AskSendTime => self.ask_send_time(composer, cx),
            ComposerEvent::Discard => self.discard_draft(key, cx),
            ComposerEvent::Ferris(event) => self.handle_ferris_bar(desk, event, cx),
            ComposerEvent::DictateRequested => self.dictate_mail(cx),
        }
    }

    pub(crate) fn new_compose(&mut self, cx: &mut Context<Self>) {
        if self.overlay_active(cx) {
            return;
        }
        self.resume_compose(cx);
    }

    /// Shows the mail the user is writing, or opens an empty one.
    fn resume_compose(&mut self, cx: &mut Context<Self>) {
        let sheet = self.compose_sheet.read(cx);
        if sheet.phase() == ComposerPhase::Sending || !sheet.snapshot(cx).is_empty() {
            self.set_view(ShellView::Compose, cx);
            return;
        }
        let stored = self
            .services
            .db()
            .read_err(|conn| draft_store::load(conn, NEW_MESSAGE_SLOT));
        let Ok(stored) = stored else {
            self.read_failed(cx);
            return;
        };
        if stored.is_some() {
            self.toast_key(StringKey::ComposeDraftRestored, cx);
        }
        let draft = stored.map(|stored| stored.draft).unwrap_or_default();
        self.show_compose(&draft, cx);
    }

    fn show_compose(&mut self, draft: &RestoredDraft, cx: &mut Context<Self>) {
        self.compose_sheet
            .update(cx, |sheet, cx| sheet.start_draft(draft, cx));
        self.load_active_compose_signature(cx);
        self.set_view(ShellView::Compose, cx);
        self.refresh_rail(cx);
    }

    /// Opens a draft as new mail. An unsent mail makes room and can be
    /// brought back.
    pub(crate) fn open_compose(&mut self, draft: &RestoredDraft, cx: &mut Context<Self>) {
        if self.make_room(cx) {
            self.show_compose(draft, cx);
            self.save_compose_draft(cx);
        }
    }

    /// Sets the mail in the compose view aside. Returns `false` when it has to
    /// stay there.
    fn make_room(&mut self, cx: &mut Context<Self>) -> bool {
        if self.compose_sheet.read(cx).phase() == ComposerPhase::Sending {
            self.toast_key(StringKey::ComposeStillPreparing, cx);
            return false;
        }
        if !self.save_compose_draft(cx) {
            return false;
        }
        let aside = self
            .services
            .db()
            .write_err(|tx| repos::set_draft_aside(tx, NEW_MESSAGE_SLOT));
        let Ok(aside) = aside else {
            self.draft_not_saved(cx);
            return false;
        };
        if aside.is_some() {
            self.drafts.aside = aside;
            self.offer_draft(
                StringKey::ComposeDraftSetAside,
                StringKey::ComposeDraftBringBack,
                ToastCommand::BringBackDraft,
                cx,
            );
        }
        true
    }

    /// Says what happened to a draft and offers the way back.
    fn offer_draft(
        &mut self,
        text: StringKey,
        label: StringKey,
        command: ToastCommand,
        cx: &mut Context<Self>,
    ) {
        let now = chrono::Local::now().timestamp_millis();
        let lang = self.state.read(cx).language;
        let toast_id = self.toasts.next_id();
        let mut toast = Toast::info(toast_id, t(lang, text), now);
        toast.kind = ToastKind::Action;
        toast.expires_at_ms = Some(now + BRING_BACK_MS);
        toast.action = Some(ToastAction {
            label: t(lang, label).to_owned(),
            kbd: None,
            command,
        });
        self.toasts.push(toast, now);
        cx.notify();
    }

    pub(crate) fn bring_back_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.drafts.aside.take() {
            self.open_draft(&key, cx);
        }
    }

    /// Opens a stored draft where it belongs: in its thread, or as new mail.
    pub(crate) fn open_draft(&mut self, key: &str, cx: &mut Context<Self>) {
        if key == NEW_MESSAGE_SLOT {
            self.resume_compose(cx);
            return;
        }
        if !repos::is_new_mail_key(key) && self.has_thread(key) {
            self.show_reply(key, cx);
            return;
        }
        let stored = self
            .services
            .db()
            .read_err(|conn| draft_store::load(conn, key));
        let stored = match stored {
            Ok(Some(stored)) => stored,
            Ok(None) => return,
            Err(_) => {
                self.read_failed(cx);
                return;
            }
        };
        if let Some(thread) = &stored.answers
            && self.take_home(key, thread, cx)
        {
            self.show_reply(thread, cx);
            return;
        }
        if !self.make_room(cx) {
            return;
        }
        let taken = self
            .services
            .db()
            .write_err(|tx| repos::take_draft_up(tx, key, NEW_MESSAGE_SLOT));
        if matches!(taken, Ok(true)) {
            self.show_compose(&stored.draft, cx);
        } else {
            self.read_failed(cx);
        }
    }

    fn has_thread(&self, key: &str) -> bool {
        let found = self.services.db().read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE thread_key = ?1)",
                [key],
                |row| row.get(0),
            )?)
        });
        found.unwrap_or(false)
    }

    /// Moves a reply that waits among the new mails back to its thread.
    /// Returns `false` when the thread is gone or has another draft.
    pub(crate) fn take_home(&mut self, key: &str, thread: &str, cx: &mut Context<Self>) -> bool {
        if !self.has_thread(thread) {
            return false;
        }
        if self.drafts.reply_thread() == Some(thread) {
            let card = self.email_sheet.read(cx).reply_card();
            let sending = card.is_some_and(|card| card.read(cx).phase() == ComposerPhase::Sending);
            if sending || !self.save_inline_reply_draft(cx) {
                return false;
            }
        }
        let moved = self.services.db().write_err(|tx| {
            if repos::get_draft(tx, thread)?.is_some() {
                return Ok(false);
            }
            repos::take_draft_up(tx, key, thread)
        });
        moved.unwrap_or(false)
    }

    /// Shows a thread with its stored reply open.
    pub(crate) fn show_reply(&mut self, thread: &str, cx: &mut Context<Self>) {
        self.drafts.reopen = Some(thread.to_owned());
        // The list only keeps a thread open that it shows.
        let mbox = if self.is_snoozed(thread) {
            crate::lists::Mbox::Snoozed
        } else {
            crate::lists::Mbox::Inbox
        };
        self.inbox_list.update(cx, |list, _| list.mbox = mbox);
        self.jump_to_thread(thread, cx);
        self.load_mailbox(cx);
    }

    /// Discards a draft. It can be brought back for
    /// [`repos::DISCARDED_RETENTION_MS`].
    pub(crate) fn discard_draft(&mut self, key: &str, cx: &mut Context<Self>) {
        // What was typed last counts too.
        let in_sheet =
            key == NEW_MESSAGE_SLOT && self.compose_sheet.read(cx).phase() != ComposerPhase::Idle;
        let in_card = self.drafts.reply_thread() == Some(key);
        let saved = if in_sheet {
            let draft = self.compose_sheet.read(cx).snapshot(cx);
            self.store_draft(key, (!draft.is_empty()).then_some(&draft), cx)
        } else if in_card {
            self.save_inline_reply_draft(cx)
        } else {
            true
        };
        if !saved {
            return;
        }
        let now = chrono::Local::now().timestamp_millis();
        let discarded = self
            .services
            .db()
            .write_err(|tx| repos::discard_draft(tx, key, now));
        let Ok(discarded) = discarded else {
            self.save_failed(cx);
            return;
        };
        if in_sheet {
            self.compose_sheet
                .update(cx, |sheet, cx| sheet.clear_fields(cx));
            if self.view(cx) == ShellView::Compose {
                self.set_view(ShellView::Inbox, cx);
            }
        }
        if in_card {
            if let Some(card) = self.email_sheet.read(cx).reply_card() {
                card.update(cx, |card, cx| {
                    card.forget_note(cx);
                    card.set_phase(ComposerPhase::Idle, cx);
                });
            }
            self.close_inline_reply(false, cx);
        }
        if discarded.is_some() {
            self.drafts.discarded_at_ms = now;
            self.offer_draft(
                StringKey::ToastDraftDeleted,
                StringKey::ToastUndo,
                ToastCommand::UndoDiscard,
                cx,
            );
        }
        self.refresh_rail(cx);
    }

    /// The undo key: brings a draft back that was discarded a moment ago.
    pub(crate) fn undo_discard(&mut self, cx: &mut Context<Self>) -> bool {
        let now = chrono::Local::now().timestamp_millis();
        now - self.drafts.discarded_at_ms < BRING_BACK_MS && self.bring_back_discarded(cx)
    }

    /// Brings back the draft that was discarded last. Returns whether there
    /// was one.
    pub(crate) fn bring_back_discarded(&mut self, cx: &mut Context<Self>) -> bool {
        if !(self.save_compose_draft(cx) && self.save_inline_reply_draft(cx)) {
            return false;
        }
        let back = self
            .services
            .db()
            .write_err(|tx| match repos::last_discarded_draft(tx)? {
                Some(key) => repos::bring_draft_back(tx, &key),
                None => Ok(None),
            });
        match back {
            Ok(Some(key)) => {
                self.open_draft(&key, cx);
                true
            }
            Ok(None) => false,
            Err(_) => {
                self.save_failed(cx);
                false
            }
        }
    }

    /// The picked mails or the open one, while the inbox is in front.
    pub(crate) fn inbox_targets(&self, cx: &gpui::App) -> Vec<String> {
        if self.view(cx) != ShellView::Inbox || self.overlay_active(cx) {
            return Vec::new();
        }
        self.inbox_list.read(cx).targets()
    }

    pub(crate) fn inbox_selection(&self, cx: &gpui::App) -> Option<String> {
        if self.view(cx) != ShellView::Inbox || self.overlay_active(cx) {
            return None;
        }
        self.inbox_list.read(cx).selected_key.clone()
    }

    pub(crate) fn forward_thread(&mut self, cx: &mut Context<Self>) {
        use crate::composer::{ForwardMessage, forward_body, forward_subject};
        let Some(key) = self.inbox_selection(cx) else {
            return;
        };
        let Ok(rows) = self
            .services
            .db()
            .read_err(|conn| repos::get_thread_messages(conn, &key, true, false, true, &[]))
        else {
            self.read_failed(cx);
            return;
        };
        let Some(last) = rows.last() else { return };
        let message = ForwardMessage {
            from_name: last.from_name.clone(),
            from_addr: last.from_addr.clone(),
            to: last
                .to
                .iter()
                .map(|r| (r.name.clone(), r.address.clone()))
                .collect(),
            cc: last
                .cc
                .iter()
                .map(|r| (r.name.clone(), r.address.clone()))
                .collect(),
            subject: last.subject.clone(),
            body_text: last.body_text.clone(),
            body_html: last.body_html.clone(),
            ..Default::default()
        };
        let attachments = self.services.db().read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, filename, mime_type, size FROM attachments
                     WHERE message_id = ?1 AND (content_id IS NULL OR content_id = '')
                     ORDER BY id",
            )?;
            let rows = stmt
                .query_map([last.id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        });
        // Without this the mail would go out without its files.
        let Ok(attachments) = attachments else {
            self.read_failed(cx);
            return;
        };
        let attachments = attachments
            .into_iter()
            .map(|(id, filename, mime_type, size)| {
                crate::composer::OutgoingAttachment::forward(
                    format!("fwd-{id}"),
                    filename.unwrap_or_else(|| format!("attachment-{id}")),
                    mime_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
                    size.unwrap_or(0).max(0) as u64,
                    id,
                )
            })
            .collect();
        let draft = RestoredDraft {
            account_id: Some(last.account_id),
            subject: forward_subject(last.subject.as_deref()),
            text_body: forward_body(&message, self.state.read(cx).language),
            attachments,
            ..Default::default()
        };
        self.open_compose(&draft, cx);
    }

    /// Stores what is in the compose view. Returns `false` when that failed, so
    /// that nothing takes its place.
    pub(crate) fn save_compose_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let sheet = self.compose_sheet.read(cx);
        if matches!(sheet.phase(), ComposerPhase::Sending | ComposerPhase::Idle) {
            return true;
        }
        let draft = sheet.snapshot(cx);
        self.store_draft(NEW_MESSAGE_SLOT, (!draft.is_empty()).then_some(&draft), cx)
    }

    /// Stores a draft, or deletes the stored one when nothing is left of it.
    pub(crate) fn store_draft(
        &mut self,
        key: &str,
        draft: Option<&RestoredDraft>,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = chrono::Local::now().timestamp_millis();
        let saved = self.services.db().write_err(|tx| match draft {
            Some(draft) => draft_store::save(tx, key, draft, None, now),
            None => repos::delete_draft(tx, key).map(|_| ()),
        });
        if saved.is_err() {
            self.draft_not_saved(cx);
            return false;
        }
        if self.drafts.unsaved {
            self.drafts.unsaved = false;
            self.toasts.dismiss(UNSAVED_TOAST, now);
        }
        true
    }

    /// Warns until the draft can be stored again. Its text is still in the
    /// window.
    fn draft_not_saved(&mut self, cx: &mut Context<Self>) {
        if self.drafts.unsaved {
            return;
        }
        self.drafts.unsaved = true;
        let now = chrono::Local::now().timestamp_millis();
        let text = t(self.state.read(cx).language, StringKey::ToastDraftNotSaved);
        let mut toast = Toast::info(UNSAVED_TOAST, text, now);
        toast.kind = ToastKind::Error;
        toast.dismiss = true;
        self.toasts.push(toast, now);
        cx.notify();
    }

    /// Reads files that were dropped or pasted and says which don't fit.
    pub(crate) fn read_files(
        &mut self,
        existing: &[crate::composer::OutgoingAttachment],
        files: OfferedFiles,
        cx: &mut Context<Self>,
    ) -> Vec<crate::composer::OutgoingAttachment> {
        let (files, problem) = read_offered(existing, files, &next_attachment_key());
        let notice = problem.map(|problem| match problem {
            AttachProblem::Limit(AddRejection::TooMany) => StringKey::ComposeTooManyFiles,
            AttachProblem::Limit(AddRejection::TooLarge) => StringKey::ComposeTooLarge,
            AttachProblem::Unreadable => StringKey::ComposeAttachFailed,
        });
        if let Some(notice) = notice {
            self.toast_key(notice, cx);
        }
        files
    }

    /// Asks for files to add to the `existing` ones. Their content is kept in
    /// memory only.
    pub(crate) fn pick_attachments(
        &self,
        existing: &[crate::composer::OutgoingAttachment],
    ) -> Result<Vec<crate::composer::OutgoingAttachment>, AppError> {
        use crate::composer::attachments::{OutgoingAttachment, total_bytes};
        let cap = usize::try_from(total_bytes(existing)).map_err(|_| AppError::InvalidInput)?;
        let picked = self
            .services
            .file_picker()
            .pick_attachments(existing.len(), cap)?;
        let key = next_attachment_key();
        Ok(picked
            .into_iter()
            .enumerate()
            .map(|(index, attachment)| {
                OutgoingAttachment::in_memory(
                    format!("{key}-{index}"),
                    attachment.filename,
                    attachment.mime_type,
                    attachment.bytes,
                )
            })
            .collect())
    }

    /// Loads the active account's structured signature (`settings["sig.<id>"]`,
    /// falling back to `accounts.signature`) into `ComposeSheet`.
    pub(crate) fn load_active_compose_signature(&mut self, cx: &mut Context<Self>) {
        let account_id = self
            .compose_sheet
            .read(cx)
            .from_picker()
            .read(cx)
            .selected_id()
            .or_else(|| self.accounts.first().map(|a| a.id));
        let Some(account_id) = account_id else {
            return;
        };
        let sig = self.load_signature_for_account(account_id);
        self.compose_sheet
            .update(cx, |sheet, cx| sheet.set_signature(sig, cx));
    }

    /// Reads `settings["sig.<account_id>"]` (falling back to `accounts.signature`)
    /// and converts it into a [`crate::composer::SignatureConfig`].
    pub(crate) fn load_signature_for_account(
        &self,
        account_id: i64,
    ) -> Option<crate::composer::SignatureConfig> {
        let key = format!("sig.{account_id}");
        let raw_json = self
            .services
            .db()
            .read_err(|conn| repos::get_setting(conn, &key))
            .ok()
            .flatten();
        let fallback = self
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .and_then(|a| a.signature.clone());
        let cfg = raw_json
            .as_deref()
            .and_then(ferripost_core::parse_signature_config)
            .or_else(|| {
                fallback
                    .as_deref()
                    .and_then(ferripost_core::parse_signature_config)
            })?;
        Some(signature_config_to_composer(&cfg))
    }
}

/// Tells the files of one mail apart, also after a restart.
fn next_attachment_key() -> String {
    format!("added-{}", uuid::Uuid::new_v4())
}

pub(crate) fn signature_config_to_composer(
    cfg: &ferripost_core::SignatureConfig,
) -> crate::composer::SignatureConfig {
    use crate::composer::{
        SignatureBlock, SignatureConfig, SignatureImage, SignatureImagePos, SignatureImageShape,
    };
    use crate::theme::parse_hex_color;
    let blocks = cfg
        .blocks
        .iter()
        .map(|k| SignatureBlock::from_key(k))
        .collect();
    let image = if cfg.img {
        cfg.img_data
            .as_deref()
            .and_then(ferripost_core::decode_data_uri)
            .map(|(mime, bytes)| SignatureImage {
                shape: match cfg.img_shape {
                    ferripost_core::SignatureImageShape::Circle => SignatureImageShape::Circle,
                    ferripost_core::SignatureImageShape::Rect => SignatureImageShape::Rect,
                    ferripost_core::SignatureImageShape::Rounded => SignatureImageShape::Rounded,
                },
                pos: match cfg.img_pos {
                    ferripost_core::SignatureImagePos::Top => SignatureImagePos::Top,
                    ferripost_core::SignatureImagePos::Bottom => SignatureImagePos::Bottom,
                    ferripost_core::SignatureImagePos::Left => SignatureImagePos::Left,
                },
                width: if cfg.img_width > 0 { cfg.img_width } else { 64 },
                height: if cfg.img_height > 0 {
                    cfg.img_height
                } else {
                    64
                },
                padding: cfg.img_padding,
                border: cfg.img_border,
                background: cfg.img_background.as_deref().and_then(parse_hex_color),
                mime_type: mime,
                bytes,
            })
    } else {
        None
    };
    SignatureConfig {
        blocks,
        values: cfg.values.clone(),
        image,
    }
}
