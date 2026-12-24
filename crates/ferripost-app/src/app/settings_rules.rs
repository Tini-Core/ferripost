//! Mail rules in the settings.

use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos;
use gpui::Context;
use tokio_util::sync::CancellationToken;

use crate::settings_ui::{DraftRulePreview, RuleAction};
use crate::shell::Shell;

impl Shell {
    pub(super) fn handle_rule_action(&mut self, action: RuleAction, cx: &mut Context<Self>) {
        match action {
            RuleAction::Draft { prompt } => {
                self.draft_mail_rule(prompt, cx);
            }

            RuleAction::Save {
                name,
                description,
                rule_json,
            } => {
                let needs_ai = rule_json.contains("aiCondition");
                self.save_setting(cx, |tx| {
                    repos::insert_rule(
                        tx,
                        &name,
                        Some(&description),
                        &description,
                        &rule_json,
                        needs_ai,
                    )
                });
                self.hydrate_settings_panels(cx);
            }

            RuleAction::Toggle { id, enabled } => {
                self.save_switch(cx, |tx| repos::set_rule_enabled(tx, id, enabled));
            }

            RuleAction::Delete { id } => {
                self.save_switch(cx, |tx| repos::delete_rule(tx, id));
            }
        }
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
