//! Interactive mutation helpers for `SettingsView` (rename, signature editor,
//! writing style, AI profile editor, task models, rules, invitations, reauth).

use ferripost_ai::providers::registry::is_loopback_url;
use ferripost_core::{MeetingRoom, SignatureConfig, https_address, render_signature_text};
use gpui::{App, Context, FocusHandle, SharedString, Window};
use zeroize::Zeroizing;

use super::events::{
    AccountAction, AiAction, CalendarAction, RuleAction, SettingsAction, StyleAction,
};
use super::providers::ProfileDraft;
use super::task_models::ModelTask;
use super::{AccountNameEdit, SettingsView};
use crate::select::Select;
use crate::theme::Palette;
use crate::ui_kit::Look;

/// How long typing has to rest before a field is saved.
const SAVE_PAUSE: std::time::Duration = std::time::Duration::from_millis(400);

impl SettingsView {
    /// The focus handle of a field that belongs to an entry of a list.
    pub(super) fn field(&self, id: impl Into<SharedString>, cx: &App) -> FocusHandle {
        self.fields
            .borrow_mut()
            .entry(id.into())
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// Runs `save` once the user stopped typing for a moment.
    pub(super) fn save_soon(
        &mut self,
        id: impl Into<SharedString>,
        cx: &mut Context<Self>,
        save: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.run_after(SAVE_PAUSE, id, cx, save);
    }

    /// Runs `then` after a while. The next call with the same `id` replaces it.
    pub(super) fn run_after(
        &mut self,
        pause: std::time::Duration,
        id: impl Into<SharedString>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(pause).await;
            let _ = view.update(cx, |view, cx| {
                then(view, cx);
                cx.notify();
            });
        });
        self.timers.insert(id.into(), task);
    }

    /// A list of choices at the right of a row. `pick` gets the position.
    pub(super) fn select(
        &self,
        id: impl Into<SharedString>,
        p: &'static Palette,
        options: Vec<SharedString>,
        chosen: Option<usize>,
        cx: &Context<Self>,
        pick: impl Fn(&mut Self, usize, &mut Context<Self>) + 'static,
    ) -> Select {
        let id: SharedString = id.into();
        let (toggle, picked) = (cx.weak_entity(), cx.weak_entity());
        Select::new(id.clone(), Look::new(self.state.theme, p), options)
            .plain()
            .chosen(chosen)
            .open(self.state.open_select.as_ref() == Some(&id))
            .on_toggle(move |open, _, cx| {
                let id = id.clone();
                let _ = toggle.update(cx, |view, cx| {
                    view.state.open_select = open.then_some(id);
                    cx.notify();
                });
            })
            .on_pick(move |i, _, cx| {
                let _ = picked.update(cx, |view, cx| {
                    view.state.open_select = None;
                    pick(view, i, cx);
                    cx.notify();
                });
            })
    }

    // --- Account name ----------------------------------------------------------

    pub(super) fn type_account_name(&mut self, id: u64, text: &str, cx: &mut Context<Self>) {
        self.account_name = Some(AccountNameEdit {
            account: id,
            text: text.to_owned(),
            saved: false,
        });
        let name = text.trim().to_owned();
        self.save_soon("account-name", cx, move |view, cx| {
            if name.is_empty() {
                return;
            }
            if let Some(edit) = &mut view.account_name {
                edit.saved = true;
            }
            if let Some(account) = view.state.accounts.iter_mut().find(|a| a.id == id) {
                account.name = name.clone();
            }
            cx.emit(SettingsAction::Account(AccountAction::Rename {
                account_id: id as i64,
                name,
            }));
            cx.notify();
        });
    }

    /// Enter and Escape leave the name field; without a name the old one stays.
    pub(super) fn account_name_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        if key != "escape" && key != "enter" {
            return;
        }
        cx.stop_propagation();
        let unsaved = self
            .account_name
            .as_ref()
            .is_some_and(|edit| !edit.saved && (key == "escape" || edit.text.trim().is_empty()));
        if unsaved {
            self.timers.remove("account-name");
            self.account_name = None;
        }
        window.focus(&self.focus);
        cx.notify();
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
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" || event.keystroke.key == "enter" {
            cx.stop_propagation();
            self.sig_editing_block = None;
            cx.notify();
        }
    }

    pub(super) fn set_sig_value(
        &mut self,
        account_id: u64,
        block: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        self.mutate_sig(
            account_id,
            |config| {
                config.values.insert(block.to_owned(), text.to_owned());
            },
            cx,
        );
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
                cx.emit(SettingsAction::Account(AccountAction::SaveSignature {
                    account_id: account_id as i64,
                    config_json,
                    plaintext,
                }));
            }
        }
    }

    // --- Writing style rules ---------------------------------------------------

    pub(super) fn type_style_rules(&mut self, id: u64, text: &str, cx: &mut Context<Self>) {
        let style = self.writing_styles.entry(id).or_default();
        style.instructions = text.to_owned();
        self.rules_saved = None;
        let instructions = text.trim().to_owned();
        self.save_soon(format!("style-rules-{id}"), cx, move |view, cx| {
            view.rules_saved = Some(id);
            cx.emit(SettingsAction::Style(StyleAction::SaveInstructions {
                account_id: id as i64,
                instructions,
            }));
            cx.notify();
        });
    }

    // --- Re-auth IMAP password -----------------------------------------------

    pub(super) fn submit_reauth_password(&mut self, account_id: u64, cx: &mut Context<Self>) {
        if self.reauth_pw_draft.is_empty() {
            return;
        }
        let pw = std::mem::replace(&mut self.reauth_pw_draft, Zeroizing::new(String::new()));
        self.reauth_pw_account = None;
        cx.emit(SettingsAction::Account(AccountAction::UpdatePassword {
            account_id: account_id as i64,
            password: pw,
        }));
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
                // Only the key is masked and edited here.
                if draft.active_field == 2
                    && crate::keyboard::edit_form_field(&mut draft.api_key, event, cx)
                {
                    cx.stop_propagation();
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn set_profile_field(&mut self, field: usize, text: &str) {
        let Some(draft) = &mut self.profile_draft else {
            return;
        };
        if field == 0 {
            draft.name = text.to_owned();
        } else {
            draft.base_url = text.to_owned();
            draft.is_local = is_loopback_url(text.trim());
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
        cx.emit(SettingsAction::Ai(AiAction::SaveProfile {
            id: draft.editing_id,
            name: draft.name.trim().to_owned(),
            base_url: draft.base_url.trim().to_owned(),
            api_style: draft.api_style,
            is_local: draft.is_local,
            api_key: key,
        }));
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

    pub(super) fn assign_model(
        &mut self,
        task: ModelTask,
        profile: &str,
        model: &str,
        cx: &mut Context<Self>,
    ) {
        self.set_task_assignment_local(task.key(), profile, model);
        cx.emit(SettingsAction::Ai(AiAction::SetTaskModel {
            task: task.key().to_owned(),
            profile_id: profile.to_owned(),
            model: model.to_owned(),
        }));
        self.load_models(profile, cx);
    }

    /// Asks for the models of a provider unless they are known.
    pub(super) fn load_models(&self, profile: &str, cx: &mut Context<Self>) {
        let known = self.ai_profiles.iter().any(|p| p.id == profile);
        if known && !self.profile_models.contains_key(profile) {
            cx.emit(SettingsAction::Ai(AiAction::LoadModels {
                profile_id: profile.to_owned(),
            }));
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
        cx.emit(SettingsAction::Rule(RuleAction::Draft { prompt }));
        cx.notify();
    }

    // --- Invitations helpers -------------------------------------------------

    /// Changes a video call setting and saves it after a pause.
    pub(super) fn edit_calls(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut super::SettingsState),
    ) {
        edit(&mut self.state);
        self.save_soon("calls", cx, |view, cx| {
            view.timers.remove("calls");
            view.emit_invite_prefs(cx);
            cx.notify();
        });
        cx.notify();
    }

    /// Saves the invitation settings, but no address that is not https and no
    /// room that is only half filled in.
    pub(super) fn emit_invite_prefs(&mut self, cx: &mut Context<Self>) {
        let jitsi = self.state.jitsi_server.trim();
        let jitsi_server = if jitsi.is_empty() {
            Some(String::new())
        } else {
            https_address(Some(jitsi))
        };
        let rooms: Option<Vec<MeetingRoom>> = self
            .state
            .meeting_rooms
            .iter()
            .filter(|room| !(room.name.trim().is_empty() && room.url.trim().is_empty()))
            .map(|room| {
                let name = room.name.trim().to_owned();
                let url = https_address(Some(&room.url))?;
                (!name.is_empty()).then_some(MeetingRoom { name, url })
            })
            .collect();
        self.rooms_error = rooms.is_none();
        cx.emit(SettingsAction::Calendar(CalendarAction::SaveInvitePrefs {
            guest_updates: self.state.guest_updates.clone(),
            jitsi_server,
            rooms_json: rooms.and_then(|rooms| serde_json::to_string(&rooms).ok()),
        }));
    }
}
