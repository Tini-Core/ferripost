//! "Summarize thread": when the user asks for it, Ferris reads the whole
//! conversation and says what was decided, what is open and what is expected.
//!
//! Summaries stay in memory until the app quits. One that is still being
//! written goes on while the user reads another email.

use std::sync::Arc;
use std::time::Duration;

use ferripost_ai::conversation::{Conversation, ConversationSummary, texts_on_server};
use ferripost_ai::tasks::ResolvedTask;
use ferripost_core::i18n::StringKey;
use ferripost_core::{AppError, span};
use gpui::Context;
use tokio_util::sync::CancellationToken;

use super::intake;
use super::services::LiveAppServices;
use crate::reader::{SummaryView, own_words};
use crate::settings_ui::FerrisMode;
use crate::shell::Shell;

/// How long to wait for emails that are still on the server.
const FETCH_TIME: Duration = Duration::from_secs(20);

pub(crate) enum Summary {
    /// Dropping the task stops the model.
    Reading {
        _task: gpui::Task<()>,
    },
    Ready(ConversationSummary),
    Failed(StringKey),
}

impl Summary {
    fn view(&self, newest: Option<i64>) -> SummaryView {
        match self {
            Self::Reading { .. } => SummaryView::Reading,
            Self::Ready(summary) => SummaryView::Ready {
                summary: summary.clone(),
                outdated: newest > summary.newest,
            },
            Self::Failed(reason) => SummaryView::Failed(*reason),
        }
    }
}

impl Shell {
    /// Shows the summary of a conversation and writes it if there is none that
    /// is up to date.
    pub(super) fn summarize(&mut self, thread: &str, cx: &mut Context<Self>) {
        self.email_sheet
            .update(cx, |sheet, cx| sheet.scroll_to_top(cx));
        let newest = self.reading.conversation();
        let newest = newest.filter(|(key, _)| *key == thread);
        let known = self.assistant.summaries.get(thread);
        match known.map(|summary| summary.view(newest.and_then(|(_, newest)| newest))) {
            Some(
                SummaryView::Reading
                | SummaryView::Ready {
                    outdated: false, ..
                },
            ) => return,
            Some(SummaryView::Ready { .. } | SummaryView::Failed(_)) | None => {}
        }
        let Some((model, runtime)) = self.drafting_model(cx).zip(self.services.tokio()) else {
            return;
        };
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let services = Arc::clone(&self.services);
        let key = thread.to_owned();
        let work = runtime.spawn({
            let key = key.clone();
            async move { read_conversation(&services, &model, key, &cancel).await }
        });
        let task = cx.spawn({
            let key = key.clone();
            async move |shell, cx| {
                let _guard = guard;
                let summary = match work.await {
                    Ok(Ok(Some(summary))) => Summary::Ready(summary),
                    Ok(Ok(None)) => Summary::Failed(StringKey::SummaryNoText),
                    Ok(Err(AppError::PolicyDenied)) => {
                        Summary::Failed(StringKey::SummaryNotAllowed)
                    }
                    Ok(Err(_)) | Err(_) => Summary::Failed(StringKey::SummaryFailed),
                };
                let _ = shell.update(cx, |shell, cx| {
                    shell.assistant.summaries.insert(key, summary);
                    shell.show_summary(cx);
                });
            }
        });
        let reading = Summary::Reading { _task: task };
        self.assistant.summaries.insert(key, reading);
        self.show_summary(cx);
    }

    /// Closes the summary of the open conversation, and stops it if it is
    /// still being written.
    pub(super) fn close_summary(&mut self, cx: &mut Context<Self>) {
        if let Some((key, _)) = self.reading.conversation() {
            self.assistant.summaries.remove(key);
        }
        self.show_summary(cx);
    }

    /// Hands the summary of the open conversation to the reader.
    pub(super) fn show_summary(&mut self, cx: &mut Context<Self>) {
        let summary = self
            .reading
            .conversation()
            .and_then(|(key, newest)| Some(self.assistant.summaries.get(key)?.view(newest)));
        let ferris_on = self.settings.read(cx).state.ferris_mode != FerrisMode::Off;
        self.email_sheet
            .update(cx, |sheet, cx| sheet.set_summary(summary, ferris_on, cx));
    }
}

/// Fetches what is missing, then asks the model. `None` when there is no text.
async fn read_conversation(
    services: &Arc<LiveAppServices>,
    model: &ResolvedTask,
    thread: String,
    cancel: &CancellationToken,
) -> Result<Option<ConversationSummary>, AppError> {
    let missing = services
        .db()
        .read_err(|conn| texts_on_server(conn, &thread))?;
    if !missing.is_empty() {
        // Without a connection the summary says how many it could not read.
        let fetch = intake::load_missing_bodies(services, &missing);
        let _ = tokio::time::timeout(FETCH_TIME, fetch).await;
    }
    let db = Arc::clone(services.db());
    let conversation = tokio::task::spawn_blocking(move || {
        let _span = span("summary.load");
        db.read_err(|conn| Conversation::load(conn, &thread, own_words))
    })
    .await
    .map_err(|_| AppError::Unavailable)??;
    let Some(conversation) = conversation else {
        return Ok(None);
    };
    let _span = span("summary.write");
    let policy = services.ai_registry().ai_policy_gate().current();
    conversation
        .summarize(services.db(), model, policy, cancel)
        .await
        .map(Some)
}
