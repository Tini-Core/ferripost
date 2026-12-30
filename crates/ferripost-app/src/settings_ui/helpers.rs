//! Interactive mutation helpers for `SettingsView` (rename, signature editor,
//! writing style, AI profile editor, task models, rules, invitations, reauth).

use ferripost_core::{MeetingRoom, SignatureConfig, https_address};
use gpui::{App, Context, FocusHandle, SharedString, Window};
use zeroize::Zeroizing;

use super::events::{
    AccountAction, AiAction, CalendarAction, RuleAction, SettingsAction, StyleAction,
};
use super::task_models::ModelTask;
use super::{AccountNameEdit, SettingsView};
use crate::composer::Signature;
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
        self.boxed_select(id, p, options, chosen, cx, pick).plain()
    }

    /// The same as a box, as wide as the place it is in.
    pub(super) fn boxed_select(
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
        window.focus(&self.focus, cx);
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
        window.focus(&self.sig_field_focus, cx);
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

    pub(crate) fn mutate_sig(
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

    /// A chip: takes a block out, or puts it at the end.
    pub(super) fn toggle_sig_block(
        &mut self,
        account_id: u64,
        kind: &'static str,
        cx: &mut Context<Self>,
    ) {
        let account = self.state.accounts.iter().find(|a| a.id == account_id);
        let address = account.map(|a| a.email.clone()).unwrap_or_default();
        self.mutate_sig(
            account_id,
            |cfg| {
                if kind == "email" && cfg.value(kind).is_empty() {
                    cfg.values.insert(kind.to_owned(), address);
                }
                if cfg.blocks.iter().any(|block| block == kind) {
                    cfg.blocks.retain(|block| block != kind);
                } else {
                    cfg.blocks.push(kind.to_owned());
                }
            },
            cx,
        );
    }

    fn emit_signature_save(&mut self, account_id: u64, cx: &mut Context<Self>) {
        if let Some(cfg) = self.signature_configs.get(&account_id) {
            let plaintext = Signature::new(cfg.clone()).text();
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

    /// Has the new password checked. The form stays until the answer is there.
    pub(super) fn submit_reauth_password(&mut self, account_id: u64, cx: &mut Context<Self>) {
        if self.reauth_pw_draft.is_empty() || self.reauth_checking {
            return;
        }
        self.reauth_checking = true;
        self.reauth_error = None;
        cx.emit(SettingsAction::Account(AccountAction::UpdatePassword {
            account_id: account_id as i64,
            password: self.reauth_pw_draft.clone(),
        }));
        cx.notify();
    }

    pub(super) fn close_reauth_form(&mut self, cx: &mut Context<Self>) {
        self.reauth_pw_account = None;
        self.reauth_pw_draft = Zeroizing::new(String::new());
        self.reauth_checking = false;
        self.reauth_error = None;
        cx.notify();
    }

    /// Signing in again worked, or `error` says why not.
    pub(crate) fn reauth_finished(
        &mut self,
        account_id: u64,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.reauth_oauth_account = None;
        // Meanwhile the user may have opened the form of another account.
        if self.reauth_pw_account == Some(account_id) {
            self.reauth_checking = false;
            if error.is_none() {
                self.close_reauth_form(cx);
            }
        }
        self.reauth_error = error.map(|error| (account_id, error));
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

    pub(super) fn apply_typed_model(
        &mut self,
        task: ModelTask,
        profile: &str,
        cx: &mut Context<Self>,
    ) {
        let typed = self.typed_model.take_if(|(of, _)| *of == task.key());
        if let Some((_, text)) = typed.filter(|(_, text)| !text.trim().is_empty()) {
            self.assign_model(task, profile, text.trim(), cx);
        }
        cx.notify();
    }

    /// Asks for the models of a provider unless they are known.
    pub(super) fn load_models(&self, profile: &str, cx: &mut Context<Self>) {
        // A provider that failed is asked again.
        let known = matches!(self.models.lists.get(profile), Some(Ok(_)));
        let allowed = self
            .ai_profiles
            .iter()
            .any(|p| p.id == profile && (p.on_device() || !self.state.local_only));
        if allowed && !known {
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
