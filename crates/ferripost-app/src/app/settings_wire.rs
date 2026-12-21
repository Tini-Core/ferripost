//! Composition-root wiring for all `SettingsAction` events emitted by
//! `SettingsView`: manual update check, account rename/color/syncRange/reauth,
//! SignatureEditor persistence, WritingStyleRows, Ferris health/providers/task
//! models, Mail rules, Calendar/CardDAV/Tasks/Invitations, Privacy PGP/S/MIME,
//! NetworkConnections, and DiagnosticsPanel.

use std::time::{Instant, SystemTime};

use ferripost_ai::providers::registry::{ProfileInput, ProfilePatch, ProfileRegistry};
use ferripost_ai::providers::{ChatCompletionsProvider, ResponsesProvider};
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_core::{AccountId, AppEvent, encode_data_uri};
use ferripost_dav::calendar::repo as cal_repo;
use ferripost_dav::contacts as card_repo;
use ferripost_db::repos::{self, AccountUpdate};
use ferripost_security::pgp::keystore::{
    PgpKeyStore, delete_own_key, export_own_key_backup, extend_own_key, generate_own_key,
    import_own_key, import_peer_key,
};
use ferripost_security::smime::certstore::{CertStore, import_p12};
use gpui::Context;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::chrome::ai_status::AiHealthState;
use crate::settings_ui::{DraftRulePreview, SettingsAction};
use crate::shell::Shell;

use super::accounts::{publish_account_changed, reload_accounts};
use super::ai_setup::apply_task_assignment;
use super::background::updates::{UpdateCheckOutcome, check_updates_now};
use super::diagnostics;

impl Shell {
    /// Subscribes to `SettingsAction` and hydrates all live Settings panels.
    pub(crate) fn connect_settings_actions(&mut self, cx: &mut Context<Self>) {
        self.hydrate_settings_panels(cx);
        cx.subscribe(&self.settings, |shell, _, action: &SettingsAction, cx| {
            shell.handle_settings_action(action.clone(), cx);
        })
        .detach();
    }

    fn handle_settings_action(&mut self, action: SettingsAction, cx: &mut Context<Self>) {
        let now_ms = chrono::Local::now().timestamp_millis();
        match action {
            SettingsAction::CheckUpdatesNow => {
                let Some(rt) = self.services.tokio() else {
                    self.settings.update(cx, |v, cx| {
                        v.state.update_checking = false;
                        cx.notify();
                    });
                    return;
                };
                let services = self.services.clone();
                let settings = self.settings.clone();
                let work = rt.spawn(async move {
                    check_updates_now(&services, &CancellationToken::new()).await
                });
                cx.spawn(async move |_, cx| {
                    let res = work.await.unwrap_or(UpdateCheckOutcome::Error);
                    let _ = settings.update(cx, |v, cx| {
                        let lang = v.state.language;
                        v.state.update_checking = false;
                        v.state.update_status = Some(match res {
                            UpdateCheckOutcome::UpToDate => {
                                t(lang, StringKey::UpdateUpToDate).into()
                            }
                            UpdateCheckOutcome::Available(ver) => {
                                i18n::fmt(lang, StringKey::UpdateAvailable, &[("v", &ver)])
                            }
                            UpdateCheckOutcome::Suppressed => {
                                t(lang, StringKey::SetAutoUpdateLocalOnly).into()
                            }
                            UpdateCheckOutcome::Error => t(lang, StringKey::ErrorState).into(),
                        });
                        cx.notify();
                    });
                })
                .detach();
            }

            SettingsAction::RenameAccount { account_id, name } => {
                let res = self.services.db().write(|tx| {
                    let taken = repos::account_name_taken(tx, &name, Some(account_id))
                        .map_err(ferripost_db::DbError::into_rusqlite)?;
                    if taken {
                        return Err(rusqlite::Error::InvalidQuery);
                    }
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            account_name: Some(name),
                            ..Default::default()
                        },
                    )
                    .map_err(ferripost_db::DbError::into_rusqlite)
                });
                if res.is_ok() {
                    reload_accounts(self, cx);
                    publish_account_changed(self, account_id);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::SetAccountColor { account_id, color } => {
                let hex = format!("#{color:06x}");
                let _ = self.services.db().write(|tx| {
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            color: Some(Some(hex)),
                            ..Default::default()
                        },
                    )
                    .map_err(ferripost_db::DbError::into_rusqlite)
                });
                publish_account_changed(self, account_id);
            }

            SettingsAction::SetAccountSyncDays {
                account_id,
                sync_days,
            } => {
                let _ = self.services.db().write(|tx| {
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            sync_days: Some(sync_days.map(i64::from)),
                            ..Default::default()
                        },
                    )
                    .map_err(ferripost_db::DbError::into_rusqlite)
                });
                publish_account_changed(self, account_id);
                let msg = t(self.state.read(cx).language, StringKey::ToastSyncRange).to_owned();
                self.push_info_toast(msg, now_ms, cx);
            }

            SettingsAction::SaveSignature {
                account_id,
                config_json,
                plaintext,
            } => {
                let key = format!("sig.{account_id}");
                let _ = self.services.db().write(|tx| {
                    repos::set_setting(tx, &key, &config_json)
                        .map_err(ferripost_db::DbError::into_rusqlite)?;
                    repos::update_account(
                        tx,
                        account_id,
                        &AccountUpdate {
                            signature: Some(Some(plaintext)),
                            ..Default::default()
                        },
                    )
                    .map_err(ferripost_db::DbError::into_rusqlite)?;
                    Ok(())
                });
                self.load_active_compose_signature(cx);
            }

            SettingsAction::PickSignatureImage { account_id } => {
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
                        self.handle_settings_action(
                            SettingsAction::SaveSignature {
                                account_id,
                                config_json,
                                plaintext,
                            },
                            cx,
                        );
                    }
                }
            }

            SettingsAction::SetStyleLearn {
                account_id,
                enabled,
            } => {
                let key = format!("ai.style.learn.{account_id}");
                let val = if enabled { "1" } else { "0" };
                let _ = self.services.db().write(|tx| {
                    repos::set_setting(tx, &key, val).map_err(ferripost_db::DbError::into_rusqlite)
                });
            }

            SettingsAction::SaveStyleInstructions {
                account_id,
                instructions,
            } => {
                let key = format!("ai.styleInstructions.{account_id}");
                let _ = self.services.db().write(|tx| {
                    repos::set_setting(tx, &key, &instructions)
                        .map_err(ferripost_db::DbError::into_rusqlite)
                });
                let msg = t(self.state.read(cx).language, StringKey::VoiceRulesSaved).to_owned();
                self.push_info_toast(msg, now_ms, cx);
            }

            SettingsAction::RelearnStyle { account_id } => {
                let db = self.services.db().clone();
                let uid = account_id.unsigned_abs();
                let count = super::ai_setup::train_account_style(&db, account_id);
                self.settings.update(cx, |v, cx| {
                    let st = v.writing_styles.entry(uid).or_default();
                    st.relearning = false;
                    match count {
                        Some(n) => {
                            st.sample_count = n as u64;
                            st.status_note = Some("✓ Updated".into());
                        }
                        None => {
                            st.status_note =
                                Some(t(v.state.language, StringKey::NoProfileYet).into());
                        }
                    }
                    cx.notify();
                });
                if count.is_some() {
                    self.hydrate_settings_panels(cx);
                }
            }

            SettingsAction::PreviewStyle { account_id } => {
                let uid = account_id.unsigned_abs();
                let instr = self
                    .settings
                    .read(cx)
                    .writing_styles
                    .get(&uid)
                    .map(|s| s.instructions.clone())
                    .unwrap_or_default();
                let preview = if instr.trim().is_empty() {
                    "Thanks for reaching out — sounds great, I'll follow up tomorrow morning."
                        .to_owned()
                } else {
                    format!("Sample reply ({instr}): Thanks for the note — happy to proceed!")
                };
                self.settings.update(cx, |v, cx| {
                    v.writing_styles.entry(uid).or_default().preview_reply = Some(preview);
                    cx.notify();
                });
            }

            SettingsAction::ReauthOAuth { account_id } => {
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

            SettingsAction::CancelReauthOAuth => {
                self.oauth_task = None;
            }

            SettingsAction::UpdateAccountPassword {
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
                    self.read_failed(cx);
                }
            }

            SettingsAction::SwitchFerrisMode(mode) => {
                let db = self.services.db().clone();
                let reg = self.settings.read(cx).registry.clone();
                match mode {
                    crate::settings_ui::FerrisMode::Off => {
                        let _ = db.write(|tx| {
                            repos::set_setting(tx, "ai.enabled", "0")
                                .map_err(ferripost_db::DbError::into_rusqlite)
                        });
                    }
                    crate::settings_ui::FerrisMode::Local => {
                        let _ = db.write(|tx| {
                            repos::set_setting(tx, "ai.enabled", "1")
                                .map_err(ferripost_db::DbError::into_rusqlite)
                        });
                        if let Some(reg) = reg {
                            let local_id = reg
                                .list_profiles()
                                .ok()
                                .and_then(|list| {
                                    list.into_iter().find(|p| p.is_local).map(|p| p.id)
                                })
                                .or_else(|| {
                                    reg.create_profile(&ProfileInput {
                                        name: "Ollama".to_owned(),
                                        base_url: "http://127.0.0.1:11434/v1".to_owned(),
                                        api_style: ferripost_ai::providers::ApiStyle::Chat,
                                        is_local: true,
                                    })
                                    .ok()
                                    .map(|p| p.id)
                                });
                            if let Some(pid) = local_id {
                                let (triage_model, draft_model) = db
                                    .read(|conn| {
                                        let tm = repos::get_setting(conn, "ai.triageModel")
                                            .ok()
                                            .flatten()
                                            .unwrap_or_default();
                                        let dm = repos::get_setting(conn, "ai.draftModel")
                                            .ok()
                                            .flatten()
                                            .unwrap_or_default();
                                        Ok((tm, dm))
                                    })
                                    .unwrap_or_default();
                                let _ =
                                    apply_task_assignment(&reg, &db, "triage", &pid, &triage_model);
                                let _ =
                                    apply_task_assignment(&reg, &db, "draft", &pid, &draft_model);
                            }
                        }
                    }
                    crate::settings_ui::FerrisMode::Cloud => {
                        let _ = db.write(|tx| {
                            repos::set_setting(tx, "ai.enabled", "1")
                                .map_err(ferripost_db::DbError::into_rusqlite)
                        });
                        if let Some(reg) = reg {
                            let _ = apply_task_assignment(&reg, &db, "triage", "openrouter", "");
                            let _ = apply_task_assignment(&reg, &db, "draft", "openrouter", "");
                        }
                    }
                }
                self.hydrate_settings_panels(cx);
                self.refresh_ai_status(cx);
            }

            SettingsAction::TestFerrisHealth => {
                self.refresh_ai_status(cx);
                let health_ok = self
                    .ai_health
                    .as_ref()
                    .map(|h| h.state == AiHealthState::Ok);
                let health_detail = self.ai_health.as_ref().map(|h| match h.state {
                    AiHealthState::Ok => {
                        t(self.state.read(cx).language, StringKey::AiStatusReady).to_owned()
                    }
                    AiHealthState::Unreachable => {
                        let names = h
                            .providers
                            .iter()
                            .filter(|p| !p.ok)
                            .map(|p| p.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        i18n::fmt(
                            self.state.read(cx).language,
                            StringKey::AiStatusUnreachable,
                            &[("names", &names)],
                        )
                    }
                    AiHealthState::Off => {
                        t(self.state.read(cx).language, StringKey::AiStatusOff).to_owned()
                    }
                });
                self.settings.update(cx, |v, cx| {
                    v.state.ferris_testing = false;
                    v.state.ferris_health_ok = health_ok;
                    v.state.ferris_health_detail = health_detail;
                    cx.notify();
                });
            }

            SettingsAction::SaveAiProfile {
                id,
                name,
                base_url,
                api_style,
                is_local,
                api_key,
            } => {
                let Some(reg) = self.settings.read(cx).registry.clone() else {
                    return;
                };
                let saved_id = match id {
                    Some(existing) => reg
                        .update_profile(
                            &existing,
                            &ProfilePatch {
                                name: Some(name.clone()),
                                base_url: Some(base_url),
                                api_style: Some(api_style),
                                is_local: Some(is_local),
                            },
                        )
                        .map(|p| p.id),
                    None => reg
                        .create_profile(&ProfileInput {
                            name: name.clone(),
                            base_url,
                            api_style,
                            is_local,
                        })
                        .map(|p| p.id),
                };
                if let Ok(pid) = saved_id {
                    if let Some(key) = api_key {
                        let _ = reg.set_profile_key(&pid, key.as_str());
                    }
                    let msg = i18n::fmt(
                        self.state.read(cx).language,
                        StringKey::ToastProfileSaved,
                        &[("name", &name)],
                    );
                    self.push_info_toast(msg, now_ms, cx);
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::DeleteAiProfile { id } => {
                if let Some(reg) = self.settings.read(cx).registry.clone() {
                    let _ = reg.delete_profile(&id);
                    self.hydrate_settings_panels(cx);
                }
            }

            SettingsAction::ClearAiProfileKey { id } => {
                if let Some(reg) = self.settings.read(cx).registry.clone() {
                    let _ = reg.clear_profile_key(&id);
                    self.hydrate_settings_panels(cx);
                }
            }

            SettingsAction::TestAiProfile { id } => {
                let Some(reg) = self.settings.read(cx).registry.clone() else {
                    return;
                };
                let Some(rt) = self.services.tokio() else {
                    return;
                };
                let settings = self.settings.clone();
                let pid = id.clone();
                let work = rt.spawn(async move { test_profile_connection(&reg, &pid).await });
                cx.spawn(async move |_, cx| {
                    let res = work.await.ok().flatten();
                    let _ = settings.update(cx, |v, cx| {
                        let lang = v.state.language;
                        if let Some(p) = v.ai_profiles.iter_mut().find(|p| p.id == id) {
                            p.test_status = Some(match res {
                                Some((count, ms)) => i18n::fmt(
                                    lang,
                                    StringKey::ProfileTestOk,
                                    &[("n", &count.to_string()), ("ms", &ms.to_string())],
                                ),
                                None => t(lang, StringKey::SyncFailed).into(),
                            });
                        }
                        cx.notify();
                    });
                })
                .detach();
            }

            SettingsAction::SetTaskModel {
                task,
                profile_id,
                model,
            } => {
                let Some(reg) = self.settings.read(cx).registry.clone() else {
                    return;
                };
                if apply_task_assignment(&reg, self.services.db(), &task, &profile_id, &model)
                    .is_ok()
                {
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::DraftRule { prompt } => {
                self.draft_mail_rule(prompt, cx);
            }

            SettingsAction::SaveRule {
                name,
                description,
                rule_json,
            } => {
                let needs_ai = rule_json.contains("aiCondition");
                let _ = self.services.db().write(|tx| {
                    repos::insert_rule(
                        tx,
                        &name,
                        Some(&description),
                        &description,
                        &rule_json,
                        needs_ai,
                    )
                    .map_err(ferripost_db::DbError::into_rusqlite)
                });
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::ToggleRule { id, enabled } => {
                let _ = self.services.db().write(|tx| {
                    repos::set_rule_enabled(tx, id, enabled)
                        .map_err(ferripost_db::DbError::into_rusqlite)
                });
            }

            SettingsAction::DeleteRule { id } => {
                let _ = self.services.db().write(|tx| {
                    repos::delete_rule(tx, id).map_err(ferripost_db::DbError::into_rusqlite)
                });
            }

            SettingsAction::SetCalendarVisible {
                calendar_id,
                visible,
            } => {
                let _ = self.services.db().write(|tx| {
                    cal_repo::set_calendar_visible(tx, calendar_id, visible)
                        .map_err(super::services::dav_sq)
                });
                self.reload_calendars(cx);
            }

            SettingsAction::RefreshCalAccount { account_id } => {
                let services = self.services.clone();
                super::background::spawn_dedicated(
                    "ferripost-caldav-refresh",
                    move || async move {
                        let _ = super::caldav::sync_account_now(&services, account_id).await;
                    },
                );
                self.reload_calendars(cx);
            }

            SettingsAction::TestCalAccount { account_id } => {
                let services = self.services.clone();
                let settings = self.settings.clone();
                super::background::spawn_dedicated(
                    "ferripost-caldav-test-acc",
                    move || async move {
                        let res = super::caldav::sync_account_now(&services, account_id).await;
                        let _ = res;
                    },
                );
                settings.update(cx, |v, cx| {
                    if let Some(a) = v.cal_account_cards.iter_mut().find(|a| a.id == account_id) {
                        a.test_status = Some("✓ Sync triggered".into());
                    }
                    cx.notify();
                });
            }

            SettingsAction::UpdateCalPassword {
                account_id,
                password,
            } => {
                let label = format!("cal:{account_id}:password");
                let _ = self
                    .services
                    .vault()
                    .put(&label, Zeroizing::new(password.as_bytes().to_vec()));
                let _ = self.services.db().write(|tx| {
                    cal_repo::set_account_state(tx, account_id, "ok", None)
                        .map_err(super::services::dav_sq)
                });
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::RemoveCalAccount { account_id } => {
                let _ = self
                    .services
                    .vault()
                    .remove(&format!("cal:{account_id}:password"));
                let _ = self.services.db().write(|tx| {
                    cal_repo::delete_cal_account(tx, account_id).map_err(super::services::dav_sq)
                });
                self.reload_calendars(cx);
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::SetCardDavSync {
                account_id,
                enabled,
            } => {
                let _ = self.services.db().write(|tx| {
                    card_repo::set_contacts_sync(tx, account_id, enabled)
                        .map_err(|_| rusqlite::Error::InvalidQuery)
                });
            }

            SettingsAction::SetAddressBookEnabled {
                addressbook_id,
                enabled,
            } => {
                let _ = self.services.db().write(|tx| {
                    card_repo::set_addressbook_enabled(tx, addressbook_id, enabled)
                        .map_err(|_| rusqlite::Error::InvalidQuery)
                });
            }

            SettingsAction::SetTasksSyncCalendar { calendar_id } => {
                let val = calendar_id.map(|id| id.to_string()).unwrap_or_default();
                let _ = self.services.db().write(|tx| {
                    repos::set_setting(tx, "tasks.caldavCalendar", &val)
                        .map_err(ferripost_db::DbError::into_rusqlite)
                });
            }

            SettingsAction::SetInvitationSender { account_id, sender } => {
                let _ = self.services.db().write(|tx| {
                    cal_repo::set_invitation_sender(tx, account_id, Some(&sender))
                        .map_err(super::services::dav_sq)
                });
                self.reload_calendars(cx);
            }

            SettingsAction::SaveInvitePrefs {
                guest_updates,
                jitsi_server,
                rooms_json,
            } => {
                let _ = self.services.db().write(|tx| {
                    repos::set_setting(tx, "calendar.guestUpdates", &guest_updates)
                        .map_err(ferripost_db::DbError::into_rusqlite)?;
                    repos::set_setting(tx, "meetings.jitsiServer", &jitsi_server)
                        .map_err(ferripost_db::DbError::into_rusqlite)?;
                    repos::set_setting(tx, "meetings.rooms", &rooms_json)
                        .map_err(ferripost_db::DbError::into_rusqlite)?;
                    Ok(())
                });
            }

            SettingsAction::PgpGenerate { account_id } => {
                let Some(acc) = self.accounts.iter().find(|a| a.id == account_id).cloned() else {
                    return;
                };
                let aid = AccountId::try_from(account_id).ok();
                let res = generate_own_key(
                    self.services.pgp_key_store().as_ref(),
                    self.services.vault().as_ref(),
                    aid,
                    Some(&acc.account_name),
                    &acc.email,
                    SystemTime::now(),
                );
                if res.is_ok() {
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::PgpImportOwn {
                account_id,
                armored,
                passphrase,
            } => {
                let aid = AccountId::try_from(account_id).ok();
                let res = import_own_key(
                    self.services.pgp_key_store().as_ref(),
                    self.services.vault().as_ref(),
                    aid,
                    &armored,
                    passphrase.as_deref().map(String::as_str),
                    SystemTime::now(),
                );
                if res.is_ok() {
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::PgpExportBackup { fingerprint } => {
                match export_own_key_backup(
                    self.services.pgp_key_store().as_ref(),
                    self.services.vault().as_ref(),
                    &fingerprint,
                    SystemTime::now(),
                ) {
                    Ok((armored, recovery_code)) => {
                        let dir = std::env::temp_dir().join("ferripost-pgp-backups");
                        let _ = std::fs::create_dir_all(&dir);
                        let path = dir.join(format!("ferripost-key-{fingerprint}.asc"));
                        let _ = std::fs::write(&path, armored.as_bytes());
                        self.settings.update(cx, |v, cx| {
                            v.pgp_recovery_code = Some(format!(
                                "Recovery code: {} (saved to {})",
                                recovery_code.as_str(),
                                path.display()
                            ));
                            cx.notify();
                        });
                        self.hydrate_settings_panels(cx);
                    }
                    Err(_) => self.read_failed(cx),
                }
            }

            SettingsAction::PgpExportPublic { fingerprint } => {
                if let Some(info) = self
                    .services
                    .pgp_key_store()
                    .list_own()
                    .into_iter()
                    .find(|k| k.fingerprint == fingerprint)
                {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(info.armored_public));
                    self.push_info_toast("Public key copied to clipboard".into(), now_ms, cx);
                }
            }

            SettingsAction::PgpExtend { fingerprint } => {
                let res = extend_own_key(
                    self.services.pgp_key_store().as_ref(),
                    self.services.vault().as_ref(),
                    &fingerprint,
                );
                if res.is_ok() {
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::PgpDeleteOwn { fingerprint } => {
                let _ = delete_own_key(
                    self.services.pgp_key_store().as_ref(),
                    self.services.vault().as_ref(),
                    &fingerprint,
                );
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::PgpImportPeer { armored } => {
                let res = import_peer_key(
                    self.services.pgp_key_store().as_ref(),
                    &armored,
                    SystemTime::now(),
                );
                if res.is_ok() {
                    self.hydrate_settings_panels(cx);
                } else {
                    self.read_failed(cx);
                }
            }

            SettingsAction::SmimeImportP12 { password } => {
                if let Ok(picked_list) = self.services.file_picker().pick_attachments(0, 0)
                    && let Some(picked) = picked_list.into_iter().next()
                {
                    let res = import_p12(
                        self.services.cert_store().as_ref(),
                        self.services.vault().as_ref(),
                        &picked.bytes,
                        password.as_str(),
                        None,
                    );
                    if res.is_ok() {
                        self.hydrate_settings_panels(cx);
                    } else {
                        self.read_failed(cx);
                    }
                }
            }

            SettingsAction::SmimeDelete { fingerprint } => {
                let _ = self.services.cert_store().delete_own(&fingerprint);
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::DiagnosticsSetEnabled { enabled } => {
                let _ = self.services.db().write(|tx| {
                    repos::set_setting(tx, "diagnostics.enabled", if enabled { "1" } else { "0" })
                        .map_err(ferripost_db::DbError::into_rusqlite)
                });
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::DiagnosticsRunBenchmark => {
                let db = self.services.db().clone();
                let settings = self.settings.clone();
                let run = cx
                    .background_executor()
                    .spawn(async move { diagnostics::run_sql_benchmarks(&db) });
                cx.spawn(async move |_, cx| {
                    let rows = run.await;
                    let _ = settings.update(cx, |v, cx| {
                        v.diagnostics.benchmark_running = false;
                        v.diagnostics.benchmarks = rows;
                        cx.notify();
                    });
                })
                .detach();
            }

            SettingsAction::DiagnosticsExport { with_benchmark } => {
                let snap = self.settings.read(cx).diagnostics.clone();
                match diagnostics::export_scrubbed_report(self.services.db(), &snap, with_benchmark)
                {
                    Ok(path) => {
                        let note = format!("Exported to {}", path.display());
                        self.settings.update(cx, |v, cx| {
                            v.diagnostics.status_note = Some(note.clone());
                            cx.notify();
                        });
                        self.push_info_toast(note, now_ms, cx);
                    }
                    Err(_) => self.read_failed(cx),
                }
            }

            SettingsAction::DiagnosticsClear => {
                self.settings.update(cx, |v, cx| {
                    v.diagnostics.benchmarks.clear();
                    v.diagnostics.status_note = Some("Cleared".into());
                    cx.notify();
                });
            }
        }
        let _ = AppEvent::SettingsChanged;
    }

    fn draft_mail_rule(&mut self, prompt: String, cx: &mut Context<Self>) {
        let Some(reg) = self.settings.read(cx).registry.clone() else {
            self.settings.update(cx, |v, cx| {
                v.rule_drafting = false;
                cx.notify();
            });
            return;
        };
        let Some(rt) = self.services.tokio() else {
            self.settings.update(cx, |v, cx| {
                v.rule_drafting = false;
                cx.notify();
            });
            return;
        };
        let (prof_id, model) = {
            let tm = &self.settings.read(cx).task_models;
            if !tm.draft_profile.is_empty() && !tm.draft_model.is_empty() {
                (tm.draft_profile.clone(), tm.draft_model.clone())
            } else {
                (tm.triage_profile.clone(), tm.triage_model.clone())
            }
        };
        let settings = self.settings.clone();
        let work = rt.spawn(async move {
            let prof = reg.get_profile(&prof_id).ok()??;
            let key = reg.api_key_for(&prof.id).ok()?;
            let locality = if prof.is_local {
                ferripost_ai::providers::TargetLocality::Local
            } else {
                ferripost_ai::providers::TargetLocality::Remote
            };
            let client = ChatCompletionsProvider::new(prof, key, reg.local_only_gate())
                .ok()?
                .with_ai_policy(reg.ai_policy_gate());
            ferripost_ai::rules::draft_rule(
                &client,
                &model,
                &prompt,
                locality,
                &CancellationToken::new(),
            )
            .await
            .ok()
        });
        cx.spawn(async move |_, cx| {
            let res = work.await.ok().flatten();
            let _ = settings.update(cx, |v, cx| {
                v.rule_drafting = false;
                match res {
                    Some(draft) => {
                        v.rule_draft = Some(DraftRulePreview {
                            name: draft.name,
                            description: draft.description,
                            rule_json: draft.rule_json,
                        });
                        v.rule_error = None;
                    }
                    None => {
                        v.rule_error = Some(t(v.state.language, StringKey::SyncFailed).into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

async fn test_profile_connection(
    registry: &ProfileRegistry,
    profile_id: &str,
) -> Option<(usize, u128)> {
    let profile = registry.get_profile(profile_id).ok()??;
    let key = registry.api_key_for(profile_id).ok()?;
    let t0 = Instant::now();
    let cancel = CancellationToken::new();
    let count = match profile.api_style {
        ferripost_ai::providers::ApiStyle::Chat => {
            let client = ChatCompletionsProvider::new(profile, key, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await.ok()?.len()
        }
        ferripost_ai::providers::ApiStyle::Responses => {
            let client = ResponsesProvider::new(profile, key, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await.ok()?.len()
        }
    };
    Some((count, t0.elapsed().as_millis()))
}
