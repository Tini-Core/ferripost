//! End-to-end hybrid search wiring: the paper palette and Ferris view share
//! one `run_search` that queries the `HybridSearchEngine` on the background
//! executor. Replacing the task drops stale results on rapid typing — an
//! older, slower query can never overwrite a newer one.
//!
//! Ferris view's event subscription (thread jumps, ask dispatch) lives in
//! [`super::ferris_wire`]; this module owns the query → hits pipeline.

use std::num::NonZeroUsize;

use ferripost_core::HybridSearchQuery;
use ferripost_db::repos;
use gpui::Context;
use rusqlite::OptionalExtension;

use crate::overlays::MailboxKind;
use crate::shell::Shell;
use crate::views::{Mailbox, SemanticHit};

/// The maximum number of search hits shown in the palette and Ferris view.
const SEARCH_LIMIT: usize = 20;

/// The raw message row tuple loaded for one search hit.
type MessageRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    i64,
);

/// One hydrated search hit: the engine's message id + score joined with the
/// message row's display metadata.
struct HydratedHit {
    message_id: i64,
    thread_key: String,
    subject: String,
    from_name: Option<String>,
    from_addr: Option<String>,
    account_name: String,
    mailbox: Mailbox,
    date_ms: i64,
    snippet: Option<String>,
}

/// Loads the display metadata for the engine's hits in one read.
fn hydrate_hits(
    db: &ferripost_db::DbHandle,
    hits: &[ferripost_core::SearchHit],
    accounts: &[repos::AccountRecord],
) -> Result<Vec<HydratedHit>, ferripost_db::DbError> {
    db.read_err(|conn| {
        let mut hydrated = Vec::with_capacity(hits.len());
        for hit in hits {
            let id = hit.message.0.get();
            let row: Option<MessageRow> = conn
                .query_row(
                    "SELECT m.thread_key, m.subject, m.from_name, m.from_addr, m.date,
                            m.snippet, m.account_id
                     FROM messages m WHERE m.id = ?1",
                    [id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                        ))
                    },
                )
                .optional()?;
            let Some((thread_key, subject, from_name, from_addr, date, snippet, account_id)) = row
            else {
                continue;
            };
            let account_name = accounts
                .iter()
                .find(|a| a.id == account_id)
                .map(|a| a.account_name.clone())
                .unwrap_or_default();
            // The mailbox of a hit derives from its folder's special use.
            let special_use: Option<String> = conn
                .query_row(
                    "SELECT f.special_use FROM messages m
                     JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()?
                .flatten();
            let mailbox = match special_use.as_deref() {
                Some("\\Sent") => Mailbox::Sent,
                Some("\\Archive") => Mailbox::Archive,
                Some("\\Inbox") => Mailbox::Inbox,
                _ => Mailbox::Other,
            };
            hydrated.push(HydratedHit {
                message_id: id,
                thread_key,
                subject: subject.unwrap_or_default(),
                from_name,
                from_addr,
                account_name,
                mailbox,
                date_ms: date.unwrap_or(0),
                snippet,
            });
        }
        Ok(hydrated)
    })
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
        let accounts = self.accounts.clone();
        let limit = NonZeroUsize::new(SEARCH_LIMIT).unwrap_or(NonZeroUsize::MIN);
        let search = cx.background_executor().spawn(async move {
            let hits = engine.search_blocking(
                &HybridSearchQuery {
                    text: trimmed,
                    account: None,
                    limit,
                },
                None,
            );
            match hits {
                Ok(hits) => hydrate_hits(&db, &hits, &accounts)
                    .map_err(|_| ferripost_core::AppError::Unavailable),
                Err(error) => Err(error),
            }
        });
        self.search_task = Some(cx.spawn(async move |shell, cx| {
            let result = search.await;
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(hydrated) => {
                        let semantic: Vec<SemanticHit> = hydrated
                            .iter()
                            .map(|hit| SemanticHit {
                                message_id: hit.message_id,
                                thread_key: hit.thread_key.clone(),
                                subject: hit.subject.clone(),
                                from_name: hit.from_name.clone(),
                                from_addr: hit.from_addr.clone(),
                                account_name: hit.account_name.clone(),
                                mailbox: hit.mailbox,
                                date_ms: hit.date_ms,
                                excerpt: hit.snippet.clone().unwrap_or_default(),
                                confidence_clear: true,
                            })
                            .collect();
                        shell.ferris_view.update(cx, |view, cx| {
                            view.set_hits(semantic, false, false, cx);
                        });
                        let palette_hits: Vec<crate::overlays::SearchHit> = hydrated
                            .iter()
                            .map(|hit| crate::overlays::SearchHit {
                                message_id: hit.message_id.to_string(),
                                thread_key: hit.thread_key.clone(),
                                subject: hit.subject.clone(),
                                from_name: hit.from_name.clone().unwrap_or_default(),
                                account_name: hit.account_name.clone(),
                                mailbox: match hit.mailbox {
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
