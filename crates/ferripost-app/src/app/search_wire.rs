//! End-to-end hybrid search wiring: the paper palette and Ferris view share
//! one `run_search` that queries the `HybridSearchEngine` on the background
//! executor. Replacing the task drops stale results on rapid typing — an
//! older, slower query can never overwrite a newer one.
//!
//! Ferris view's event subscription (thread jumps, ask dispatch) lives in
//! [`super::ferris_wire`]; this module owns the query → hits pipeline.

use std::num::NonZeroUsize;
use std::time::Duration;

use ferripost_core::{AppError, HybridSearchQuery};
use ferripost_search::describe_hits;
use gpui::Context;

use crate::overlays::MailboxKind;
use crate::shell::Shell;
use crate::views::{Mailbox, SemanticHit};

/// The maximum number of search hits shown in the palette and Ferris view.
const SEARCH_LIMIT: usize = 20;

/// The model takes a moment for each question, so it waits until the typing
/// pauses. Searching for words alone starts at once.
const TYPING_PAUSE: Duration = Duration::from_millis(200);

fn mailbox_of(special_use: Option<&str>) -> Mailbox {
    match special_use {
        Some("\\Sent") => Mailbox::Sent,
        Some("\\Archive") => Mailbox::Archive,
        Some("\\Inbox") => Mailbox::Inbox,
        _ => Mailbox::Other,
    }
}

impl Shell {
    /// Runs a hybrid search for `query` on the background executor and pushes
    /// the ranked hits into Ferris view and the paper palette. Replacing
    /// `search_task` cancels delivery of stale results on rapid typing.
    ///
    /// Called from the palette's query input and Ferris view's search field
    /// (wired in Wave 5D) and exercised by the wiring tests.
    pub(crate) fn run_search(&mut self, query: String, cx: &mut Context<Self>) {
        let trimmed = query.trim().to_owned();
        self.search_task = None;
        if trimmed.is_empty() {
            self.ferris_view
                .update(cx, |view, cx| view.set_hits(Vec::new(), false, false, cx));
            self.palette.update(cx, |palette, cx| {
                palette.show_hits(Vec::new(), cx);
            });
            return;
        }
        let engine = self.services.search_engine().clone();
        let db = self.services.db().clone();
        let limit = NonZeroUsize::new(SEARCH_LIMIT).unwrap_or(NonZeroUsize::MIN);
        let by_meaning = self.services.search_index.is_cached();
        let executor = cx.background_executor().clone();
        let search = cx.background_executor().spawn(async move {
            let vector = if by_meaning {
                executor.timer(TYPING_PAUSE).await;
                engine.embed_query(&trimmed).await
            } else {
                None
            };
            let query = HybridSearchQuery {
                text: trimmed,
                account: None,
                limit,
            };
            let hits = engine.search_blocking(&query, vector.as_deref())?;
            db.read(|conn| describe_hits(conn, &query.text, &hits))
                .map_err(|_| AppError::Unavailable)
        });
        self.search_task = Some(cx.spawn(async move |shell, cx| {
            let result = search.await;
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(found) => {
                        let semantic: Vec<SemanticHit> = found
                            .iter()
                            .map(|hit| SemanticHit {
                                message_id: hit.message_id,
                                thread_key: hit.thread_key.clone(),
                                subject: hit.subject.clone().unwrap_or_default(),
                                from_name: hit.from_name.clone(),
                                from_addr: hit.from_addr.clone(),
                                account_name: hit.account_name.clone(),
                                mailbox: mailbox_of(hit.special_use.as_deref()),
                                date_ms: hit.date_ms,
                                excerpt: hit.excerpt.clone(),
                                confidence_clear: hit.clear,
                            })
                            .collect();
                        shell.ferris_view.update(cx, |view, cx| {
                            view.set_hits(semantic, false, false, cx);
                        });
                        let palette_hits: Vec<crate::overlays::SearchHit> = found
                            .iter()
                            .map(|hit| crate::overlays::SearchHit {
                                message_id: hit.message_id.to_string(),
                                thread_key: hit.thread_key.clone(),
                                subject: hit.subject.clone().unwrap_or_default(),
                                from_name: hit.from_name.clone().unwrap_or_default(),
                                account_name: hit.account_name.clone(),
                                mailbox: match mailbox_of(hit.special_use.as_deref()) {
                                    Mailbox::Inbox => MailboxKind::Inbox,
                                    Mailbox::Sent => MailboxKind::Sent,
                                    Mailbox::Archive => MailboxKind::Archive,
                                    Mailbox::Other => MailboxKind::Other,
                                },
                                date_ms: Some(hit.date_ms),
                            })
                            .collect();
                        shell.palette.update(cx, |palette, cx| {
                            palette.show_hits(palette_hits, cx);
                        });
                    }
                    Err(_) => {
                        shell
                            .palette
                            .update(cx, |palette, cx| palette.show_hits(Vec::new(), cx));
                        shell.ferris_view.update(cx, |view, cx| {
                            view.set_hits(Vec::new(), false, true, cx);
                        });
                        shell.read_failed(cx);
                    }
                }
                cx.notify();
            });
        }));
    }
}
