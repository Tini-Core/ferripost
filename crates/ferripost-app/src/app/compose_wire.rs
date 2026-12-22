//! Compose wiring: opening, keeping and discarding the new mail, forwarding
//! and the signature of the chosen account. `sending` takes over on Send.

use ferripost_core::AppError;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos;
use gpui::Context;

use super::compose_assist::PersistedComposeDraft;
use super::ferris_writes::Desk;
use super::sending::SendDesk;
use crate::chrome::{Toast, ToastAction, ToastCommand, ToastKind};
use crate::composer::{
    AddRejection, AttachProblem, ComposeSheetEvent, ComposerPhase, NEW_MESSAGE_SLOT, OfferedFiles,
    RestoredDraft, read_offered,
};
use crate::shell::{Shell, ShellView};

/// How long a mail that made room for another one is offered back.
const BRING_BACK_MS: i64 = 10_000;

impl Shell {
    pub(crate) fn connect_compose(&mut self, cx: &mut Context<Self>) {
        let editor = self.compose_sheet.read(cx).editor();
        cx.observe(&editor, |shell, _, cx| shell.schedule_draft_save(cx))
            .detach();
        cx.observe(&self.compose_sheet, |shell, _, cx| {
            shell.schedule_draft_save(cx)
        })
        .detach();
        cx.subscribe(&self.compose_sheet, |shell, sheet, event, cx| match event {
            ComposeSheetEvent::PickAttachments => match shell.pick_compose_attachments(cx) {
                Ok(_) | Err(AppError::Cancelled) => {}
                Err(_) => shell.toast_key(StringKey::ComposeAttachFailed, cx),
            },
            ComposeSheetEvent::AttachFiles(files) => {
                let existing = sheet.read(cx).attachments().to_vec();
                let files = shell.read_files(&existing, files.clone(), cx);
                sheet.update(cx, |sheet, cx| sheet.add_attachments(files, cx));
            }
            ComposeSheetEvent::Send(draft) => {
                shell.send_draft(SendDesk::Sheet(sheet), (**draft).clone(), cx)
            }
            ComposeSheetEvent::Discard => {
                shell.delete_saved_draft(NEW_MESSAGE_SLOT, cx);
                shell.set_view(ShellView::Inbox, cx);
            }
            ComposeSheetEvent::Ferris(event) => shell.handle_ferris_bar(Desk::NewMail, event, cx),
            ComposeSheetEvent::DictateRequested => shell.dictate_mail(cx),
        })
        .detach();
        self.connect_new_mail_recipients(cx);
    }

    pub(crate) fn new_compose(&mut self, cx: &mut Context<Self>) {
        if self.overlay_active(cx) {
            return;
        }
        if self.compose_sheet.read(cx).phase() == ComposerPhase::Idle {
            self.resume_compose(cx);
        } else {
            // Resume the current unsent message without losing files or recipients.
            self.set_view(ShellView::Compose, cx);
        }
    }

    /// Brings back the mail the user was writing, or opens an empty one.
    fn resume_compose(&mut self, cx: &mut Context<Self>) {
        let Ok(stored) = self.services.db().read_err(PersistedComposeDraft::load) else {
            self.read_failed(cx);
            return;
        };
        let draft = stored
            .map(PersistedComposeDraft::restored)
            .or_else(|| self.compose_aside.take());
        if draft.is_some() {
            self.toast_key(StringKey::ComposeDraftRestored, cx);
        }
        self.show_compose(&draft.unwrap_or_default(), cx);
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
        let sheet = self.compose_sheet.read(cx);
        let unsent = if sheet.phase() == ComposerPhase::Idle {
            let stored = self.services.db().read_err(PersistedComposeDraft::load);
            let Ok(stored) = stored else {
                self.read_failed(cx);
                return;
            };
            stored.map(PersistedComposeDraft::restored)
        } else {
            Some(sheet.snapshot(cx))
        };
        let displaced = unsent.filter(|unsent| {
            // A mail that failed may still be stored as the draft.
            let same = unsent.to == draft.to
                && unsent.subject == draft.subject
                && unsent.text_body == draft.text_body;
            !unsent.is_empty() && !same
        });
        if let Some(displaced) = displaced {
            self.compose_aside = Some(displaced);
            let now = chrono::Local::now().timestamp_millis();
            let lang = self.state.read(cx).language;
            self.toast_seq += 1;
            let text = t(lang, StringKey::ComposeDraftSetAside);
            let mut toast = Toast::info(self.toast_seq, text, now);
            toast.kind = ToastKind::Action;
            toast.expires_at_ms = Some(now + BRING_BACK_MS);
            toast.action = Some(ToastAction {
                label: t(lang, StringKey::ComposeDraftBringBack).to_owned(),
                kbd: None,
                command: ToastCommand::BringBackDraft,
            });
            self.toasts.push(toast, now);
        }
        self.show_compose(draft, cx);
    }

    pub(crate) fn bring_back_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.compose_aside.take() {
            self.show_compose(&draft, cx);
        }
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
        let attachments = self
            .services
            .db()
            .read(|conn| {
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
            })
            .unwrap_or_default()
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

    /// Stores the new mail with its recipients. Its text also goes to
    /// `drafts`, which feeds the list of open drafts.
    pub(crate) fn save_compose_draft(&mut self, cx: &mut Context<Self>) {
        let sheet = self.compose_sheet.read(cx);
        if matches!(sheet.phase(), ComposerPhase::Sending | ComposerPhase::Idle) {
            return;
        }
        let draft = sheet.snapshot(cx);
        let now = chrono::Local::now().timestamp_millis();
        let saved = self.services.db().write_err(|tx| {
            PersistedComposeDraft::of(&draft).save(tx)?;
            if draft.text_body.is_empty() {
                repos::delete_draft(tx, NEW_MESSAGE_SLOT).map(|_| ())
            } else {
                let (text, html) = (&draft.text_body, &draft.html_body);
                repos::upsert_draft(tx, NEW_MESSAGE_SLOT, text, html, now)
            }
        });
        if saved.is_err() {
            self.read_failed(cx);
        }
    }

    /// Saves the active draft for a thread (autosave).
    pub(crate) fn save_active_draft(
        &mut self,
        thread_key: &str,
        text: &str,
        html: &str,
        cx: &mut Context<Self>,
    ) {
        let key = thread_key.to_owned();
        let text = text.to_owned();
        let html = html.to_owned();
        let now_ms = chrono::Local::now().timestamp_millis();
        let db = self.services.db().clone();
        let result = db.write(|tx| {
            repos::upsert_draft(tx, &key, &text, &html, now_ms)
                .map_err(ferripost_db::DbError::into_rusqlite)
        });
        if result.is_err() {
            self.read_failed(cx);
        }
    }

    /// Loads the saved draft for a thread, if any.
    ///
    /// Called when opening a thread with a saved draft (wired in Wave 5D)
    /// and exercised by the wiring tests.
    pub(crate) fn load_saved_draft(
        &self,
        thread_key: &str,
    ) -> Result<Option<repos::DraftRecord>, AppError> {
        self.services
            .db()
            .read(|conn| {
                repos::get_draft(conn, thread_key).map_err(ferripost_db::DbError::into_rusqlite)
            })
            .map_err(|_| AppError::Unavailable)
    }

    /// Deletes the saved draft for a thread.
    ///
    /// Called when a draft is discarded (wired in Wave 5D) and exercised by
    /// the wiring tests.
    pub(crate) fn delete_saved_draft(&mut self, key: &str, cx: &mut Context<Self>) {
        let deleted = self.services.db().write_err(|tx| {
            if key == NEW_MESSAGE_SLOT {
                PersistedComposeDraft::clear(tx)?;
            }
            repos::delete_draft(tx, key)
        });
        if deleted.is_err() {
            self.read_failed(cx);
        }
    }

    /// Picks attachments through the bounded platform picker into the
    /// compose sheet. P2 #16: bytes stay IN MEMORY (`AttachmentSource::InMemory`)
    /// — the old world-readable `temp_dir()/ferripost-attach-<pid>` spooling is
    /// gone. Returns how many were added.
    pub(crate) fn pick_compose_attachments(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<usize, AppError> {
        let offered = self.pick_attachments(self.compose_sheet.read(cx).attachments())?;
        let added = offered.len();
        self.compose_sheet
            .update(cx, |sheet, cx| sheet.add_attachments(offered, cx));
        Ok(added)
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

    /// Asks for files to add to the `existing` ones.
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

/// Tells the files of one mail apart.
fn next_attachment_key() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("added-{number}")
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
