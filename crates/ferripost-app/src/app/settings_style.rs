//! Learning the writing style of the user.

use ferripost_ai::drafts::{DraftEvent, DraftRequest, DraftTask};
use ferripost_core::AppError;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::repos;
use gpui::Context;
use tokio_util::sync::CancellationToken;

use crate::settings_ui::{StyleAction, WritingStyleView};
use crate::shell::Shell;

impl Shell {
    pub(super) fn handle_style_action(&mut self, action: StyleAction, cx: &mut Context<Self>) {
        match action {
            StyleAction::SetLearn {
                account_id,
                enabled,
            } => {
                let key = format!("ai.style.learn.{account_id}");
                let val = if enabled { "1" } else { "0" };
                self.save_switch(cx, |tx| repos::set_setting(tx, &key, val));
            }

            StyleAction::SaveInstructions {
                account_id,
                instructions,
            } => {
                let key = format!("ai.styleInstructions.{account_id}");
                if !self.save_setting(cx, |tx| repos::set_setting(tx, &key, &instructions)) {
                    self.settings.update(cx, |view, cx| {
                        view.rules_saved = None;
                        cx.notify();
                    });
                }
            }

            StyleAction::Relearn { account_id } => {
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

            StyleAction::Preview { account_id } => self.sample_reply(account_id, cx),
        }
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
}
