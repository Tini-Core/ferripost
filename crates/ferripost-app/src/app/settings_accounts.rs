//! Changes to mail accounts in the settings.

use ferripost_core::encode_data_uri;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::DbError;
use ferripost_db::repos::{self, AccountUpdate};
use gpui::Context;
use zeroize::Zeroizing;

use crate::settings_ui::AccountAction;
use crate::shell::Shell;

use super::accounts::{publish_account_changed, reload_accounts};

impl Shell {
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
                self.load_active_compose_signature(cx);
            }

            AccountAction::PickSignatureImage { account_id } => {
                if let Ok(picked_list) = self.services.file_picker().pick_attachments(0, 0)
                    && let Some(picked) = picked_list.into_iter().next()
                    && picked.bytes.len() <= 60_000
                {
                    let mime = if picked.mime_type.starts_with("image/") {
                        picked.mime_type
                    } else {
                        "image/png".to_owned()
                    };
                    let uri = encode_data_uri(&mime, &picked.bytes);
                    let uid = account_id.unsigned_abs();
                    let json_and_txt = self.settings.update(cx, |v, cx| {
                        let cfg = v.signature_configs.entry(uid).or_default();
                        cfg.img = true;
                        cfg.img_data = Some(uri);
                        let txt = ferripost_core::render_signature_text(cfg);
                        let json = serde_json::to_string(cfg).ok();
                        cx.notify();
                        json.map(|j| (j, txt))
                    });
                    if let Some((config_json, plaintext)) = json_and_txt {
                        self.handle_account_action(
                            AccountAction::SaveSignature {
                                account_id,
                                config_json,
                                plaintext,
                            },
                            cx,
                        );
                    }
                }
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
            } => {
                let label = format!("account:{account_id}:password");
                let ok = self
                    .services
                    .vault()
                    .put(&label, Zeroizing::new(password.as_bytes().to_vec()))
                    .is_ok();
                if ok {
                    let msg =
                        t(self.state.read(cx).language, StringKey::ToastReauthorized).to_owned();
                    self.push_info_toast(msg, now_ms, cx);
                    publish_account_changed(self, account_id);
                } else {
                    self.save_failed(cx);
                }
            }

            AccountAction::Sync { .. } => {
                self.sync_now(cx);
            }
        }
    }
}
