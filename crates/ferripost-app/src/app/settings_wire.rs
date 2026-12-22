//! Composition-root wiring for all `SettingsAction` events emitted by
//! `SettingsView`: manual update check, account rename/color/syncRange/reauth,
//! SignatureEditor persistence, WritingStyleRows, Ferris health/providers/task
//! models, Mail rules, Calendar/CardDAV/Tasks/Invitations, Privacy PGP/S/MIME,
//! NetworkConnections, and DiagnosticsPanel.

use std::time::Instant;

use ferripost_ai::drafts::{DraftEvent, DraftRequest, DraftTask};
use ferripost_ai::providers::registry::{ProfileInput, ProfilePatch, ProfileRegistry};
use ferripost_ai::providers::{ChatCompletionsProvider, ResponsesProvider};
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_core::{AppError, encode_data_uri};
use ferripost_dav::calendar::repo as cal_repo;
use ferripost_dav::contacts as card_repo;
use ferripost_db::repos::{self, AccountUpdate};
use gpui::Context;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::settings_ui::{DraftRulePreview, SettingsAction, WritingStyleView};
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
            }

            SettingsAction::RelearnStyle { account_id } => {
                let db = self.services.db().clone();
                let work = cx
                    .background_executor()
                    .spawn(async move { ferripost_ai::drafts::learn_profile(&db, account_id) });
                cx.spawn(async move |shell, cx| {
                    let learned = matches!(work.await, Ok(Some(_)));
                    let _ = shell.update(cx, |shell, cx| {
                        let lang = shell.state.read(cx).language;
                        shell.set_style_view(account_id, cx, |style| {
                            style.relearning = false;
                            style.failure =
                                (!learned).then(|| t(lang, StringKey::VoiceNoSent).to_owned());
                        });
                        if learned {
                            shell.toast_key(StringKey::ToastVoiceRefreshed, cx);
                            shell.hydrate_settings_panels(cx);
                        }
                    });
                })
                .detach();
            }

            SettingsAction::PreviewStyle { account_id } => self.sample_reply(account_id, cx),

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

            SettingsAction::LoadModels { profile_id } => {
                let registry = self.services.ai_registry().clone();
                let Some(runtime) = self.services.tokio() else {
                    return;
                };
                let settings = self.settings.clone();
                let id = profile_id.clone();
                let work = runtime.spawn(async move { profile_models(&registry, &id).await });
                cx.spawn(async move |_, cx| {
                    if let Ok(Some(models)) = work.await {
                        let _ = settings.update(cx, |view, cx| {
                            view.profile_models.insert(profile_id, models);
                            cx.notify();
                        });
                    }
                })
                .detach();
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
                // Shows when it ended through `CalendarsRefreshed`.
                super::background::spawn_dedicated(
                    "ferripost-caldav-refresh",
                    move || async move {
                        let _ = super::caldav::sync_account_now(&services, account_id).await;
                    },
                );
                self.settings.update(cx, |view, cx| {
                    for account in &mut view.cal_account_cards {
                        if account.id == account_id {
                            account.state = "syncing".into();
                        }
                    }
                    cx.notify();
                });
            }

            SettingsAction::SyncAccount { .. } => {
                self.sync_now(cx);
            }

            SettingsAction::DownloadSearchModel => {
                let Some(runtime) = self.services.tokio() else {
                    return;
                };
                let services = self.services.clone();
                let work = runtime.spawn(async move {
                    super::background::search_index::fetch_model(&services).await
                });
                cx.spawn(async move |shell, cx| {
                    // The line beside the button tells about a failure.
                    if let Ok(Ok(())) = work.await {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.toast_key(StringKey::ToastEmbedReady, cx);
                        });
                    }
                })
                .detach();
            }

            SettingsAction::TestCalAccount { account_id } => {
                let Some(runtime) = self.services.tokio() else {
                    return;
                };
                let services = self.services.clone();
                let work = runtime
                    .spawn(async move { super::caldav::test_account(&services, account_id).await });
                cx.spawn(async move |shell, cx| {
                    let result = work.await;
                    let _ = shell.update(cx, |shell, cx| {
                        let lang = shell.state.read(cx).language;
                        let problem = match result {
                            Ok(Ok(count)) => {
                                let n = count.to_string();
                                let text = i18n::fmt(lang, StringKey::CalTestOk, &[("n", &n)]);
                                let now = chrono::Local::now().timestamp_millis();
                                shell.push_info_toast(text, now, cx);
                                None
                            }
                            Ok(Err(error)) => Some(super::caldav::describe_dav_error(lang, &error)),
                            Err(_) => Some(t(lang, StringKey::SyncFailed).to_owned()),
                        };
                        shell.settings.update(cx, |view, cx| {
                            let account = view
                                .cal_account_cards
                                .iter_mut()
                                .find(|account| account.id == account_id);
                            if let Some(account) = account {
                                account.busy = false;
                                account.problem = problem;
                            }
                            cx.notify();
                        });
                    });
                })
                .detach();
            }

            SettingsAction::UpdateCalPassword {
                account_id,
                password,
            } => {
                let label = super::caldav::password_label(account_id);
                let secret = Zeroizing::new(password.as_bytes().to_vec());
                let saved = self.services.vault().put(&label, secret).is_ok()
                    && self
                        .services
                        .db()
                        .write(|tx| {
                            cal_repo::set_account_state(tx, account_id, "idle", None)
                                .map_err(super::services::dav_sq)
                        })
                        .is_ok();
                if !saved {
                    self.read_failed(cx);
                    return;
                }
                self.toast_key(StringKey::ToastCredUpdated, cx);
                self.hydrate_settings_panels(cx);
                self.handle_settings_action(SettingsAction::RefreshCalAccount { account_id }, cx);
            }

            SettingsAction::RemoveCalAccount { account_id } => {
                let _ = self
                    .services
                    .vault()
                    .remove(&super::caldav::password_label(account_id));
                let _ = self.services.db().write(|tx| {
                    cal_repo::delete_cal_account(tx, account_id).map_err(super::services::dav_sq)
                });
                self.reload_calendars(cx);
                self.hydrate_settings_panels(cx);
            }

            SettingsAction::SetCardDavSync {
                account_id,
                enabled,
            } => self.set_contacts_sync(account_id, enabled, cx),

            SettingsAction::SetAddressBookEnabled {
                addressbook_id,
                enabled,
            } => {
                let saved = self.services.db().write(|tx| {
                    card_repo::set_addressbook_enabled(tx, addressbook_id, enabled)
                        .map_err(|_| rusqlite::Error::InvalidQuery)
                });
                match saved {
                    Ok(()) => self.services.calendar_sync.request(),
                    Err(_) => self.read_failed(cx),
                }
                self.hydrate_settings_panels(cx);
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
                    for (key, value) in [
                        ("meetings.jitsiServer", &jitsi_server),
                        ("meetings.rooms", &rooms_json),
                    ] {
                        if let Some(value) = value {
                            repos::set_setting(tx, key, value)
                                .map_err(ferripost_db::DbError::into_rusqlite)?;
                        }
                    }
                    Ok(())
                });
            }

            SettingsAction::Keys(action) => self.handle_key_action(action, cx),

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

            SettingsAction::DiagnosticsExport => self.export_diagnostics(cx),
        }
    }

    /// Writes the measurements to a file that the user picks.
    fn export_diagnostics(&mut self, cx: &mut Context<Self>) {
        let folder = super::keys_wire::home_folder("Downloads");
        let day = chrono::Local::now().format("%Y-%m-%d");
        let name = format!("ferripost-diagnostics-{day}.json");
        let target = cx.prompt_for_new_path(&folder, Some(&name));
        let snapshot = self.settings.read(cx).diagnostics.clone();
        let db = self.services.db().clone();
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(path))) = target.await else {
                return;
            };
            let file = path.clone();
            let written = cx
                .background_executor()
                .spawn(async move { diagnostics::export(&db, snapshot, &file) })
                .await;
            let _ = shell.update(cx, |shell, cx| {
                let lang = shell.state.read(cx).language;
                let text = if written.is_ok() {
                    let file = path.file_name().unwrap_or_default().to_string_lossy();
                    i18n::fmt(lang, StringKey::DiagExported, &[("file", &file)])
                } else {
                    t(lang, StringKey::DiagExportFailed).to_owned()
                };
                shell.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
            });
        })
        .detach();
    }

    fn set_style_view(
        &self,
        account_id: i64,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut WritingStyleView),
    ) {
        self.settings.update(cx, |view, cx| {
            change(
                view.writing_styles
                    .entry(account_id.unsigned_abs())
                    .or_default(),
            );
            cx.notify();
        });
    }

    /// Lets the writing model answer a made-up mail in the user's style.
    fn sample_reply(&mut self, account_id: i64, cx: &mut Context<Self>) {
        let engine = self.draft_engine(cx).zip(self.services.tokio());
        let Some((engine, runtime)) = engine else {
            self.set_style_view(account_id, cx, |style| style.previewing = false);
            return;
        };
        let work = runtime.spawn(async move {
            let mut text = String::new();
            let request = DraftRequest {
                task: DraftTask::Sample { account_id },
                note: String::new(),
                draft: String::new(),
            };
            let mut collect = |event| {
                if let DraftEvent::Text(part) = event {
                    text.push_str(&part);
                }
            };
            let cancel = CancellationToken::new();
            engine.write(&request, &mut collect, &cancel).await?;
            Ok::<_, AppError>(text.trim().to_owned())
        });
        cx.spawn(async move |shell, cx| {
            let result = work.await;
            let _ = shell.update(cx, |shell, cx| {
                let lang = shell.state.read(cx).language;
                shell.set_style_view(account_id, cx, |style| {
                    style.previewing = false;
                    match result {
                        Ok(Ok(text)) => style.preview_reply = Some(text),
                        Ok(Err(AppError::User(error))) => {
                            style.failure = Some(error.localized(lang).to_owned());
                        }
                        _ => style.failure = Some(t(lang, StringKey::StyleSampleFailed).to_owned()),
                    }
                });
            });
        })
        .detach();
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
        let settings = self.settings.clone();
        let work = rt.spawn(async move {
            use ferripost_ai::tasks::{AiTask, resolve_decision, resolve_task};
            let lane = ferripost_core::Lane::Foreground;
            let text = resolve_task(&reg, AiTask::Draft, lane).ok()?.ok()?;
            let ai_conditions = resolve_decision(&reg, lane).ok()?.is_some();
            let cancel = CancellationToken::new();
            ferripost_ai::rules::draft_rule(reg.db(), &text, &prompt, ai_conditions, &cancel)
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

/// Counts the models of a provider and how long the answer took.
async fn test_profile_connection(
    registry: &ProfileRegistry,
    profile_id: &str,
) -> Option<(usize, u128)> {
    let t0 = Instant::now();
    let models = profile_models(registry, profile_id).await?;
    Some((models.len(), t0.elapsed().as_millis()))
}

async fn profile_models(registry: &ProfileRegistry, profile_id: &str) -> Option<Vec<String>> {
    let profile = registry.get_profile(profile_id).ok()??;
    let key = registry.api_key_for(profile_id).ok()?;
    let cancel = CancellationToken::new();
    let models = match profile.api_style {
        ferripost_ai::providers::ApiStyle::Chat => {
            let client = ChatCompletionsProvider::new(profile, key, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await
        }
        ferripost_ai::providers::ApiStyle::Responses => {
            let client = ResponsesProvider::new(profile, key, registry.local_only_gate())
                .ok()?
                .with_ai_policy(registry.ai_policy_gate());
            client.list_models(&cancel).await
        }
    };
    Some(models.ok()?.into_iter().map(|model| model.id).collect())
}
