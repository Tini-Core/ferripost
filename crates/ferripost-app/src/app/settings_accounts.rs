//! Changes to mail accounts in the settings.

use ferripost_core::i18n::{StringKey, t};
use ferripost_core::{MAX_IMAGE_DATA_URI_CHARS, SignatureConfig};
use ferripost_db::DbError;
use ferripost_db::repos::{self, AccountUpdate};
use gpui::Context;

use crate::settings_ui::AccountAction;
use crate::shell::Shell;

use super::accounts::{publish_account_changed, reload_accounts};
use super::ferris_writes::Desk;
use super::signature_image::{SignaturePicture, fit_picture, read_picture};

impl Shell {
    /// Puts a picture into the signature. A photo takes a moment to scale.
    fn set_signature_image(
        &mut self,
        account_id: i64,
        read: impl FnOnce() -> Option<SignaturePicture> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let picture = cx.background_executor().spawn(async move { read() });
        cx.spawn(async move |shell, cx| {
            let picture = picture.await;
            let _ = shell.update(cx, |shell, cx| {
                let Some(picture) = picture else {
                    shell.toast_key(StringKey::SigImgReadError, cx);
                    return;
                };
                shell.settings.update(cx, |view, cx| {
                    let change = |config: &mut SignatureConfig| {
                        config.img = true;
                        config.img_data = Some(picture.data_uri);
                        config.img_width = picture.width;
                        config.img_height = picture.height;
                    };
                    view.mutate_sig(account_id.unsigned_abs(), change, cx);
                });
            });
        })
        .detach();
    }

    pub(super) fn handle_account_action(&mut self, action: AccountAction, cx: &mut Context<Self>) {
        let now_ms = chrono::Local::now().timestamp_millis();
        match action {
            AccountAction::Rename { account_id, name } => {
                let res = self.services.db().write(|tx| {
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            account_name: Some(name),
                            ..Default::default()
                        },
                    )
                });
                match res {
                    Ok(_) => publish_account_changed(self, account_id),
                    Err(DbError::NameTaken) => self.toast_key(StringKey::AccountNameTaken, cx),
                    Err(_) => self.save_failed(cx),
                }
                // Also after a failure: the page shows the stored name again.
                reload_accounts(self, cx);
            }

            AccountAction::SetColor { account_id, color } => {
                let hex = format!("#{color:06x}");
                let saved = self.save_setting(cx, |tx| {
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            color: Some(Some(hex)),
                            ..Default::default()
                        },
                    )
                });
                if saved {
                    publish_account_changed(self, account_id);
                } else {
                    reload_accounts(self, cx);
                }
            }

            AccountAction::SetSyncDays {
                account_id,
                sync_days,
            } => {
                let saved = self.save_setting(cx, |tx| {
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            sync_days: Some(sync_days.map(i64::from)),
                            ..Default::default()
                        },
                    )
                });
                if !saved {
                    reload_accounts(self, cx);
                    return;
                }
                publish_account_changed(self, account_id);
                let msg = t(self.state.read(cx).language, StringKey::ToastSyncRange).to_owned();
                self.push_info_toast(msg, now_ms, cx);
            }

            AccountAction::SaveSignature {
                account_id,
                config_json,
                plaintext,
            } => {
                let key = format!("sig.{account_id}");
                // What was typed stays in the editor when it can't be stored.
                self.save_setting(cx, |tx| {
                    repos::set_setting(tx, &key, &config_json)?;
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            signature: Some(Some(plaintext)),
                            ..Default::default()
                        },
                    )
                });
                self.load_signature(Desk::NewMail, cx);
            }

            AccountAction::PickSignatureImage { account_id } => {
                let picked = self.services.file_picker().pick_attachments(0, 0);
                if let Some(file) = picked.ok().and_then(|files| files.into_iter().next()) {
                    self.set_signature_image(
                        account_id,
                        move || fit_picture(&file.bytes, MAX_IMAGE_DATA_URI_CHARS),
                        cx,
                    );
                }
            }

            AccountAction::DropSignatureImage { account_id, path } => {
                self.set_signature_image(account_id, move || read_picture(&path), cx);
            }

            AccountAction::PasteSignature { account_id } => self.paste_signature(account_id, cx),
            AccountAction::PickSignatureFile { account_id } => {
                self.pick_signature_file(account_id, cx);
            }
            AccountAction::DropSignatureFile { account_id, path } => {
                self.read_signature_file(account_id, path, cx);
            }

            AccountAction::Reauth { account_id } => {
                let Some(acc) = self.accounts.iter().find(|a| a.id == account_id).cloned() else {
                    return;
                };
                let provider = match acc.provider {
                    repos::Provider::Gmail => crate::views::OAuthProvider::Gmail,
                    repos::Provider::Microsoft => crate::views::OAuthProvider::Microsoft,
                    _ => return,
                };
                self.start_oauth_reauth(account_id, provider, cx);
            }

            AccountAction::CancelReauth => {
                self.oauth_task = None;
            }

            AccountAction::UpdatePassword {
                account_id,
                password,
            } => self.change_password(account_id, &password, cx),

            AccountAction::Sync { .. } => {
                self.sync_now(cx);
            }

            AccountAction::NameSender {
                account_id,
                sender_id,
                name,
            } => self.name_sender(account_id, sender_id, &name, cx),
            AccountAction::AddSender {
                account_id,
                email,
                name,
            } => self.add_sender(account_id, &email, &name, cx),
            AccountAction::RemoveSender { sender_id } => {
                self.save_setting(cx, |tx| repos::remove_sender_address(tx, sender_id));
                reload_accounts(self, cx);
            }
            AccountAction::FindShared { account_id } => self.find_shared(account_id, cx),
            AccountAction::AddShared {
                account_id,
                mailbox,
            } => self.open_shared(account_id, mailbox, cx),
            AccountAction::Away {
                account_id,
                request,
            } => self.ask_for_away(account_id, request, cx),
        }
    }
}
