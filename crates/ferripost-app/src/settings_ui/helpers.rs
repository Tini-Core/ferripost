//! Interactive mutation helpers for `SettingsView` (rename, signature editor,
//! writing style, AI profile editor, task models, rules, invitations, reauth).

use ferripost_ai::providers::registry::is_loopback_url;
use ferripost_core::{MeetingRoom, SignatureConfig, https_address, render_signature_text};
use gpui::{Context, Window};
use zeroize::Zeroizing;

use super::SettingsView;
use super::events::SettingsAction;
use super::providers::ProfileDraft;

impl SettingsView {
    // --- Account inline rename ------------------------------------------------

    pub(super) fn start_rename_account(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(a) = self.state.accounts.iter().find(|a| a.id == id) {
            self.rename_account_id = Some(id);
            self.rename_draft = a.name.clone();
            window.focus(&self.rename_focus);
            cx.notify();
        }
    }

    pub(super) fn handle_rename_key(
        &mut self,
        id: u64,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.rename_account_id = None;
                self.rename_draft.clear();
                cx.notify();
            }
            "enter" => {
                cx.stop_propagation();
                let next = self
                    .rename_draft
                    .trim()
                    .chars()
                    .take(40)
                    .collect::<String>();
                self.rename_account_id = None;
                if !next.is_empty() {
                    if let Some(a) = self.state.accounts.iter_mut().find(|a| a.id == id) {
                        a.name = next.clone();
                    }
                    cx.emit(SettingsAction::RenameAccount {
                        account_id: id as i64,
                        name: next,
                    });
                }
                cx.notify();
            }
            _ => {
                if crate::keyboard::edit_form_field(&mut self.rename_draft, event, cx) {
                    if self.rename_draft.chars().count() > 40 {
                        self.rename_draft = self.rename_draft.chars().take(40).collect();
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        }
    }

    // --- SignatureEditor helpers ---------------------------------------------

    pub(super) fn focus_sig_block(
        &mut self,
        account_id: u64,
        block: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sig_editing_block = Some((account_id, block));
        window.focus(&self.sig_field_focus);
        cx.notify();
    }

    pub(super) fn handle_sig_block_key(
        &mut self,
        account_id: u64,
        block: &str,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" || event.keystroke.key == "enter" {
            cx.stop_propagation();
            self.sig_editing_block = None;
            cx.notify();
            return;
        }
        let default_name = self
            .state
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let entry = self
            .signature_configs
            .entry(account_id)
            .or_insert_with(|| SignatureConfig::with_default_name(&default_name));
        let val = entry.values.entry(block.to_owned()).or_default();
        if crate::keyboard::edit_form_field(val, event, cx) {
            cx.stop_propagation();
            self.emit_signature_save(account_id, cx);
            cx.notify();
        }
    }

    pub(super) fn mutate_sig(
        &mut self,
        account_id: u64,
        f: impl FnOnce(&mut SignatureConfig),
        cx: &mut Context<Self>,
    ) {
        let default_name = self
            .state
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let entry = self
            .signature_configs
            .entry(account_id)
            .or_insert_with(|| SignatureConfig::with_default_name(&default_name));
        f(entry);
        self.emit_signature_save(account_id, cx);
        cx.notify();
    }

    pub(super) fn move_sig_block(
        &mut self,
        account_id: u64,
        idx: usize,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        self.mutate_sig(
            account_id,
            |cfg| {
                let target = idx as isize + delta;
                if target >= 0 && (target as usize) < cfg.blocks.len() {
                    cfg.blocks.swap(idx, target as usize);
                }
            },
            cx,
        );
    }

    pub(super) fn remove_sig_block(&mut self, account_id: u64, idx: usize, cx: &mut Context<Self>) {
        self.mutate_sig(
            account_id,
            |cfg| {
                if idx < cfg.blocks.len() {
                    cfg.blocks.remove(idx);
                }
            },
            cx,
        );
    }

    pub(super) fn add_sig_block(&mut self, account_id: u64, kind: &str, cx: &mut Context<Self>) {
        let k = kind.to_owned();
        self.mutate_sig(account_id, |cfg| cfg.blocks.push(k), cx);
    }

    fn emit_signature_save(&mut self, account_id: u64, cx: &mut Context<Self>) {
        if let Some(cfg) = self.signature_configs.get(&account_id) {
            let plaintext = render_signature_text(cfg);
            if let Some(a) = self.state.accounts.iter_mut().find(|a| a.id == account_id) {
                a.signature = plaintext.clone();
            }
            if let Ok(config_json) = serde_json::to_string(cfg) {
                cx.emit(SettingsAction::SaveSignature {
                    account_id: account_id as i64,
                    config_json,
                    plaintext,
                });
            }
        }
    }

    // --- Writing style instructions ------------------------------------------

    pub(super) fn toggle_style_instructions(
        &mut self,
        account_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.style_instr_editing == Some(account_id) {
            self.style_instr_editing = None;
            let instr = self
                .writing_styles
                .get(&account_id)
                .map(|w| w.instructions.clone())
                .unwrap_or_default();
            cx.emit(SettingsAction::SaveStyleInstructions {
                account_id: account_id as i64,
                instructions: instr,
            });
        } else {
            self.style_instr_editing = Some(account_id);
            window.focus(&self.style_instr_focus);
        }
        cx.notify();
    }

    pub(super) fn handle_style_instr_key(
        &mut self,
        account_id: u64,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" || event.keystroke.key == "enter" {
            cx.stop_propagation();
            self.style_instr_editing = None;
            let instr = self
                .writing_styles
                .get(&account_id)
                .map(|w| w.instructions.clone())
                .unwrap_or_default();
            cx.emit(SettingsAction::SaveStyleInstructions {
                account_id: account_id as i64,
                instructions: instr,
            });
            cx.notify();
            return;
        }
        let instr = &mut self
            .writing_styles
            .entry(account_id)
            .or_default()
            .instructions;
        if crate::keyboard::edit_form_field(instr, event, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    // --- Re-auth IMAP password -----------------------------------------------

    pub(super) fn submit_reauth_password(&mut self, account_id: u64, cx: &mut Context<Self>) {
        if self.reauth_pw_draft.is_empty() {
            return;
        }
        let pw = std::mem::replace(&mut self.reauth_pw_draft, Zeroizing::new(String::new()));
        self.reauth_pw_account = None;
        cx.emit(SettingsAction::UpdateAccountPassword {
            account_id: account_id as i64,
            password: pw,
        });
        cx.notify();
    }

    // --- Ferris ProfileEditor CRUD ----------------------------------------------

    pub(super) fn open_profile_editor(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = match id.and_then(|target| self.ai_profiles.iter().find(|p| p.id == target)) {
            Some(p) => ProfileDraft {
                editing_id: Some(p.id.clone()),
                name: p.name.clone(),
                base_url: p.base_url.clone(),
                api_style: p.api_style,
                is_local: p.is_local,
                api_key: Zeroizing::new(String::new()),
                active_field: 0,
            },
            None => ProfileDraft::default(),
        };
        self.profile_draft = Some(draft);
        window.focus(&self.profile_editor_focus);
        cx.notify();
    }

    pub(super) fn handle_profile_draft_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = &mut self.profile_draft else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.profile_draft = None;
                cx.notify();
            }
            "tab" => {
                cx.stop_propagation();
                draft.active_field = (draft.active_field + 1) % 3;
                cx.notify();
            }
            "enter" => {
                cx.stop_propagation();
                self.submit_profile_draft(cx);
            }
            _ => {
                let target = match draft.active_field {
                    0 => &mut draft.name,
                    1 => &mut draft.base_url,
                    _ => &mut *draft.api_key,
                };
                if crate::keyboard::edit_form_field(target, event, cx) {
                    if draft.active_field == 1 {
                        draft.is_local = is_loopback_url(draft.base_url.trim());
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn submit_profile_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.profile_draft.take() else {
            return;
        };
        if draft.name.trim().is_empty() || draft.base_url.trim().is_empty() {
            return;
        }
        let key = (!draft.api_key.trim().is_empty()).then_some(draft.api_key);
        cx.emit(SettingsAction::SaveAiProfile {
            id: draft.editing_id,
            name: draft.name.trim().to_owned(),
            base_url: draft.base_url.trim().to_owned(),
            api_style: draft.api_style,
            is_local: draft.is_local,
            api_key: key,
        });
        cx.notify();
    }

    // --- TaskModels helpers --------------------------------------------------

    pub(super) fn set_task_assignment_local(&mut self, task: &str, profile_id: &str, model: &str) {
        match task {
            "triage" => {
                self.task_models.triage_profile = profile_id.to_owned();
                self.task_models.triage_model = model.to_owned();
            }
            "draft" => {
                self.task_models.draft_profile = profile_id.to_owned();
                self.task_models.draft_model = model.to_owned();
            }
            "decision" => {
                self.task_models.decision_profile = profile_id.to_owned();
                self.task_models.decision_model = model.to_owned();
            }
            "stt" => {
                self.task_models.stt_profile = profile_id.to_owned();
                self.task_models.stt_model = model.to_owned();
                self.state.dictation_apple = profile_id == "apple";
            }
            _ => {}
        }
    }

    pub(super) fn handle_task_model_key(
        &mut self,
        task: &'static str,
        profile_id: &str,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" || event.keystroke.key == "enter" {
            cx.stop_propagation();
            self.task_model_editing = None;
            let model = match task {
                "triage" => self.task_models.triage_model.clone(),
                "draft" => self.task_models.draft_model.clone(),
                "decision" => self.task_models.decision_model.clone(),
                "stt" => self.task_models.stt_model.clone(),
                _ => String::new(),
            };
            cx.emit(SettingsAction::SetTaskModel {
                task: task.to_owned(),
                profile_id: profile_id.to_owned(),
                model,
            });
            cx.notify();
            return;
        }
        let field = match task {
            "triage" => &mut self.task_models.triage_model,
            "draft" => &mut self.task_models.draft_model,
            "decision" => &mut self.task_models.decision_model,
            "stt" => &mut self.task_models.stt_model,
            _ => return,
        };
        if crate::keyboard::edit_form_field(field, event, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    // --- Rules helpers -------------------------------------------------------

    pub(super) fn trigger_draft_rule(&mut self, cx: &mut Context<Self>) {
        let prompt = self.rule_prompt.trim().to_owned();
        if prompt.is_empty() || self.rule_drafting {
            return;
        }
        self.rule_drafting = true;
        self.rule_error = None;
        cx.emit(SettingsAction::DraftRule { prompt });
        cx.notify();
    }

    // --- Invitations helpers -------------------------------------------------

    pub(super) fn add_meeting_room_draft(&mut self, cx: &mut Context<Self>) {
        let name = self.room_draft_name.trim().to_owned();
        let Some(url) = https_address(Some(&self.room_draft_url)) else {
            return;
        };
        if name.is_empty() || self.state.meeting_rooms.len() >= ferripost_core::MAX_MEETING_ROOMS {
            return;
        }
        self.state.meeting_rooms.push(MeetingRoom { name, url });
        self.room_draft_name.clear();
        self.room_draft_url.clear();
        self.emit_invite_prefs(cx);
        cx.notify();
    }

    pub(super) fn emit_invite_prefs(&self, cx: &mut Context<Self>) {
        let jitsi = if self.state.jitsi_server.trim().is_empty() {
            String::new()
        } else {
            https_address(Some(&self.state.jitsi_server)).unwrap_or_default()
        };
        let rooms_json =
            serde_json::to_string(&self.state.meeting_rooms).unwrap_or_else(|_| "[]".into());
        cx.emit(SettingsAction::SaveInvitePrefs {
            guest_updates: self.state.guest_updates.clone(),
            jitsi_server: jitsi,
            rooms_json,
        });
    }
}
