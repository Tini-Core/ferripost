//! Hydration of live Settings panels from SQLite, vault/keystores, AI
//! registry and CalDAV/CardDAV repos.

use ferripost_ai::dictation::APPLE;
use ferripost_ai::providers::ProfilePreset;
use ferripost_ai::tasks::{AiTask, BlockReason, task_block};
use ferripost_core::i18n::{self, StringKey, t};
use ferripost_core::{
    AiConnectionInput, CalendarConnectionInput, Language, MailConnectionInput,
    NetworkConnectionsInput, NetworkTask, ORG_CONFIG, Updates, build_network_connections,
    parse_meeting_rooms, parse_signature_config,
};
use ferripost_dav::calendar::repo as cal_repo;
use ferripost_dav::contacts as card_repo;
use ferripost_dav::{contacts_sync, microsoft};
use ferripost_db::{DbError, repos};
use gpui::Context;

use crate::settings_ui::{
    AddressBookView, AiProfileView, CalAccountCardView, CalItemView, RuleItemView,
    TaskModelAssignments, VtodoCalendarChoice, WritingStyleView,
};
use crate::shell::Shell;

/// The books that Google and Microsoft have no name for.
fn book_name(lang: Language, url: &str) -> Option<&'static str> {
    let key = match url {
        contacts_sync::DIRECTORY_BOOK => StringKey::CardDirectory,
        contacts_sync::COLLEAGUES_BOOK => StringKey::CardColleagues,
        url if url.strip_prefix(microsoft::HOME_URL) == Some("contacts") => StringKey::CardMain,
        _ => return None,
    };
    Some(t(lang, key))
}

impl Shell {
    /// Refreshes all live Settings panels (signatures, writing styles, AI
    /// profiles & task models, mail rules, CalDAV/CardDAV cards, VTODO lists,
    /// invitations prefs, PGP/S/MIME keys, AppLock capabilities, Network
    /// connections).
    pub(crate) fn hydrate_settings_panels(&mut self, cx: &mut Context<Self>) {
        let db = self.services.db().clone();
        let accounts = self.accounts.clone();
        let registry = self.settings.read(cx).registry.clone();
        let lock_mgr = self.services.lock_manager().clone();
        let biometrics = lock_mgr.biometrics_available();
        let has_pw = lock_mgr.has_password();
        let lang = self.state.read(cx).language;
        let default_mail_app = ferripost_macos::default_mail_app::is_this();

        let read = db.read(|conn| {
            let mut sigs = std::collections::HashMap::new();
            let mut styles = std::collections::HashMap::new();
            for a in &accounts {
                let uid = a.id.unsigned_abs();
                if let Some(raw) = repos::get_setting(conn, &format!("sig.{}", a.id))?
                    && let Some(cfg) = parse_signature_config(&raw)
                {
                    sigs.insert(uid, cfg);
                }
                let learn = repos::get_setting(conn, &format!("ai.style.learn.{}", a.id))?
                    .is_none_or(|v| v != "0");
                let instr = repos::get_setting(conn, &format!("ai.styleInstructions.{}", a.id))?
                    .unwrap_or_default();
                let profile = ferripost_ai::drafts::stored_profile(conn, a.id);
                let closing = profile
                    .as_ref()
                    .and_then(|profile| profile.closings.first().cloned());
                let traits = profile.map(style_traits).unwrap_or_default();
                let learned = repos::get_setting(conn, &format!("ai.styleMeta.{}", a.id))?
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|v| Some((v["replies"].as_u64()?, v["updatedAt"].as_i64()?)));
                styles.insert(
                    uid,
                    WritingStyleView {
                        learn_enabled: learn,
                        learned,
                        traits,
                        closing,
                        instructions: instr,
                        ..WritingStyleView::default()
                    },
                );
            }

            let get = |k: &str| {
                let read = repos::get_setting(conn, k);
                read.map(Option::unwrap_or_default)
            };
            // OpenRouter works without a choice, so its default shows.
            let model = |task: AiTask| match get(task.model_key())? {
                none if none.is_empty() && get(task.profile_key())? == "openrouter" => {
                    Ok(task.openrouter_default().unwrap_or_default().to_owned())
                }
                model => Ok::<_, DbError>(model),
            };
            let sorts_with_apple = get("ai.triageProvider")? == "apple";
            let task_models = TaskModelAssignments {
                triage_profile: if sorts_with_apple {
                    "apple".to_owned()
                } else {
                    get("ai.triageProfile")?
                },
                triage_model: model(AiTask::Triage)?,
                draft_profile: get("ai.draftProfile")?,
                draft_model: model(AiTask::Draft)?,
                decision_profile: get("ai.decisionProfile")?,
                decision_model: get("ai.decisionModel")?,
                stt_profile: match get("ai.sttProfile")? {
                    none if none.is_empty() => APPLE.to_owned(),
                    profile => profile,
                },
                stt_model: get("ai.sttModel")?,
            };

            let rules: Vec<RuleItemView> = repos::list_rules(conn)?
                .into_iter()
                .map(|r| RuleItemView {
                    id: r.id,
                    name: r.name,
                    description: r.description.unwrap_or_default(),
                    enabled: r.enabled,
                    has_ai_condition: r.rule_json.contains("aiCondition"),
                    hit_count: r.hits,
                })
                .collect();

            let cal_accounts = cal_repo::list_cal_accounts(conn)?;
            let mut cal_cards = Vec::new();
            for acc in cal_accounts {
                let cals: Vec<CalItemView> = cal_repo::list_calendars(conn, acc.id)?
                    .into_iter()
                    .map(|c| CalItemView {
                        id: c.id,
                        display_name: c.display_name,
                        color: c.color,
                        visible: c.visible,
                        read_only: c.read_only,
                    })
                    .collect();
                let (pending_ops, dead_ops) = cal_repo::count_account_ops(conn, acc.id)?;
                let card_acc = card_repo::get_contacts_account(conn, acc.id)?;
                let books: Vec<AddressBookView> = card_repo::list_addressbooks(conn, acc.id)?
                    .into_iter()
                    .map(|b| AddressBookView {
                        id: b.id,
                        display_name: book_name(lang, &b.url).map_or(b.display_name, str::to_owned),
                        enabled: b.enabled,
                        contact_count: b.contact_count,
                    })
                    .collect();
                let host = url::Url::parse(&acc.server_url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .unwrap_or_else(|| acc.server_url.clone());
                cal_cards.push(CalAccountCardView {
                    id: acc.id,
                    provider: acc.provider,
                    name: acc.name,
                    username: acc.username,
                    host,
                    state: acc.state,
                    last_error: acc.last_error,
                    last_sync: acc.last_sync,
                    pending_ops,
                    dead_ops,
                    auto_schedule: acc.auto_schedule,
                    itip_sender: acc.itip_sender.unwrap_or_else(|| {
                        if acc.auto_schedule {
                            "server".into()
                        } else {
                            "ferripost".into()
                        }
                    }),
                    calendars: cals,
                    carddav_enabled: card_acc.as_ref().is_some_and(|c| c.enabled),
                    carddav_error: card_acc.as_ref().and_then(|c| c.error.clone()),
                    carddav_last_sync: card_acc.and_then(|c| c.last_sync),
                    address_books: books,
                    busy: false,
                    problem: None,
                });
            }

            let vtodo_cals: Vec<VtodoCalendarChoice> = cal_repo::list_vtodo_calendars(conn)?
                .into_iter()
                .map(|(id, acc, name)| VtodoCalendarChoice {
                    id,
                    label: format!("{acc} / {name}"),
                })
                .collect();
            let tasks_sync_cal = repos::get_setting(conn, "tasks.caldavCalendar")?
                .and_then(|v| v.parse::<i64>().ok());
            let guest_updates = repos::get_setting(conn, "calendar.guestUpdates")?
                .filter(|v| v == "ask" || v == "auto")
                .unwrap_or_else(|| "ask".into());
            let jitsi_server =
                repos::get_setting(conn, "meetings.jitsiServer")?.unwrap_or_default();
            let meeting_rooms = repos::get_setting(conn, "meetings.rooms")?
                .and_then(|raw| parse_meeting_rooms(Some(&raw)))
                .unwrap_or_default();

            Ok((
                sigs,
                styles,
                task_models,
                rules,
                cal_cards,
                vtodo_cals,
                tasks_sync_cal,
                guest_updates,
                jitsi_server,
                meeting_rooms,
            ))
        });
        // What is on screen stays: empty fields would look like lost settings.
        let Ok((
            sigs,
            styles,
            task_models,
            rules,
            cal_cards,
            vtodo_cals,
            tasks_sync_cal,
            guest_updates,
            jitsi_server,
            meeting_rooms,
        )) = read
        else {
            self.read_failed(cx);
            return;
        };

        // AI profiles
        let ai_profiles: Vec<AiProfileView> = registry
            .as_deref()
            .and_then(|r| r.list_profiles().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let has_key = registry
                    .as_deref()
                    .and_then(|r| r.api_key_for(&p.id).ok().flatten())
                    .is_some();
                AiProfileView {
                    id: p.id,
                    name: p.name,
                    base_url: p.base_url,
                    api_style: p.api_style,
                    is_local: p.is_local,
                    builtin: p.preset == ProfilePreset::Openrouter,
                    managed: p.managed,
                    has_key,
                }
            })
            .collect();

        let keys = super::keys_wire::stored_keys(&self.services);
        let keys_unread = i18n::t(self.state.read(cx).language, StringKey::KeyListFailed);

        let st = self.settings.read(cx);
        let net_input = NetworkConnectionsInput {
            local_only: st.state.local_only,
            ai_enabled: st.state.ferris_mode != crate::settings_ui::FerrisMode::Off,
            auto_update: st.state.auto_update,
            update_url: match ORG_CONFIG.updates.as_ref() {
                Some(Updates::Url { url }) => Some(url.clone()),
                Some(Updates::Github { repo }) => Some(format!(
                    "https://api.github.com/repos/{repo}/releases/latest"
                )),
                _ => None,
            },
            embeddings_cached: self.services.search_index.is_cached(),
            speech_cached: self.services.speech.state() == crate::settings_ui::ModelState::Ready,
            pgp_key_lookup: st.state.pgp_key_lookup,
            pgp_keyserver: "https://keys.openpgp.org".into(),
            mail_accounts: accounts
                .iter()
                .map(|a| MailConnectionInput {
                    label: a.account_name.clone(),
                    imap_host: a.imap_host.clone(),
                    smtp_host: a.smtp_host.clone(),
                    provider: a.provider.as_str().to_owned(),
                })
                .collect(),
            calendar_accounts: cal_cards
                .iter()
                .map(|c| CalendarConnectionInput {
                    label: c.name.clone(),
                    server_url: c.host.clone(),
                })
                .collect(),
            ai_profiles: ai_profiles
                .iter()
                .map(|p| {
                    let mut tasks = Vec::new();
                    if task_models.triage_profile == p.id {
                        tasks.push(NetworkTask::Sort);
                    }
                    if task_models.draft_profile == p.id {
                        tasks.push(NetworkTask::Write);
                    }
                    if task_models.decision_profile == p.id {
                        tasks.push(NetworkTask::Decide);
                    }
                    if task_models.stt_profile == p.id {
                        tasks.push(NetworkTask::Dictate);
                    }
                    AiConnectionInput {
                        label: p.name.clone(),
                        base_url: p.base_url.clone(),
                        is_local: p.is_local,
                        tasks,
                    }
                })
                .collect(),
        };
        let network = build_network_connections(&net_input);

        let ai_enabled = db
            .read(|conn| repos::get_setting(conn, "ai.enabled"))
            .ok()
            .flatten()
            .is_none_or(|v| v != "0");
        let draft_is_cloud = ai_profiles
            .iter()
            .find(|p| p.id == task_models.draft_profile)
            .is_some_and(|p| !p.is_local);
        let derived_ferris_mode = if !ai_enabled {
            crate::settings_ui::FerrisMode::Off
        } else if draft_is_cloud {
            crate::settings_ui::FerrisMode::Cloud
        } else {
            crate::settings_ui::FerrisMode::Local
        };

        let ferris_block = self.resolve_drafting().err();
        let mut task_blocks = std::collections::HashMap::new();
        for (key, task) in [
            ("triage", AiTask::Triage),
            ("draft", AiTask::Draft),
            ("decision", AiTask::Decision),
        ] {
            let block = registry
                .as_deref()
                .and_then(|registry| task_block(registry, task).ok().flatten());
            let apple = key == "triage" && task_models.triage_profile == "apple";
            if let Some(block) = block.filter(|block| !apple || *block == BlockReason::Off) {
                task_blocks.insert(key, block);
            }
        }
        let error_count = self.report_problem.read(cx).log_len();

        self.show_speech_model(cx);
        self.settings.update(cx, |v, cx| {
            v.state.ferris_block = ferris_block;
            v.signature_configs = sigs;
            v.writing_styles = styles;
            v.ai_profiles = ai_profiles;
            v.task_models = task_models;
            v.models.blocks = task_blocks;
            v.state.openrouter_has_key = v
                .ai_profiles
                .iter()
                .any(|profile| profile.builtin && profile.has_key);
            v.rules = rules;
            v.calendar_templates = accounts
                .iter()
                .filter(|account| account.shared.is_none())
                .map(super::caldav::template_of)
                .collect();
            v.cal_account_cards = cal_cards;
            v.vtodo_calendars = vtodo_cals;
            v.tasks_sync_calendar = tasks_sync_cal;
            match keys {
                Ok(keys) => (v.own_pgp_keys, v.peer_pgp_keys, v.smime_certs) = keys,
                // The lists on screen stay: an empty one would mean "no keys".
                Err(_) => v.keys.error = Some(keys_unread.to_owned()),
            }
            v.network = network;
            v.state.error_count = error_count;
            v.state.guest_updates = guest_updates;
            // Not over something that is being typed.
            if !v.timers.contains_key("calls") && !v.rooms_error {
                v.state.jitsi_server = jitsi_server;
                v.state.meeting_rooms = meeting_rooms;
            }
            v.state.app_lock_biometrics = biometrics;
            v.state.is_default_mail_app = default_mail_app;
            v.state.app_lock_has_password = has_pw;
            v.state.ferris_mode = derived_ferris_mode;
            cx.notify();
        });
    }
}

/// What the settings page tells about a learned style.
pub(super) fn style_traits(profile: ferripost_ai::drafts::StyleProfile) -> Vec<String> {
    let mut traits: Vec<String> = profile
        .style_notes
        .into_iter()
        .map(|note| note.trim_end_matches('.').to_owned())
        .collect();
    if profile.formality != "unknown" {
        traits.push(profile.formality);
    }
    traits.push(profile.languages.join("/"));
    traits.retain(|text| !text.is_empty());
    traits
}
