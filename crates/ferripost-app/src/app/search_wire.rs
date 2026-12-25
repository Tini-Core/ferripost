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
use ferripost_search::{FoundMail, SearchStop, describe_hits};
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

/// Adds what the meaning of the question brought up. Mails that clearly match by
/// their words were on the screen already and keep their places, so nobody opens
/// a mail that slipped under the pointer.
fn refine(by_words: Vec<FoundMail>, all: Vec<FoundMail>) -> Vec<FoundMail> {
    let mut found: Vec<FoundMail> = by_words.into_iter().filter(|mail| mail.clear).collect();
    for mail in all {
        if !found
            .iter()
            .any(|known| known.thread_key == mail.thread_key)
        {
            found.push(mail);
        }
    }
    found.truncate(SEARCH_LIMIT);
    found
}

impl Shell {
    /// Runs a hybrid search for `query` on the background executor and pushes
    /// the ranked hits into Ferris view and the paper palette. Mail with the
    /// words of the question shows at once, mail with a similar meaning follows
    /// when the typing pauses. Replacing `search_task` stops the old search and
    /// drops its results.
    pub(crate) fn run_search(&mut self, query: String, cx: &mut Context<Self>) {
        let trimmed = query.trim().to_owned();
        self.mailbox.search = None;
        if trimmed.is_empty() {
            self.show_found(&[], false, cx);
            return;
        }
        let engine = self.services.search_engine().clone();
        let db = self.services.db().clone();
        let query = HybridSearchQuery {
            text: trimmed,
            account: None,
            limit: NonZeroUsize::new(SEARCH_LIMIT).unwrap_or(NonZeroUsize::MIN),
        };
        let by_meaning = self.services.search_index.is_cached() && engine.uses_meaning(&query);
        let executor = cx.background_executor().clone();
        self.mailbox.search = Some(cx.spawn(async move |shell, cx| {
            // Lives as long as this task and stops the search with it.
            let stop = SearchStop::default();
            let search = |vector: Option<Vec<f32>>| {
                let (engine, db, query) = (engine.clone(), db.clone(), query.clone());
                let signal = stop.signal();
                let kind = if vector.is_some() {
                    "search.meaning"
                } else {
                    "search.words"
                };
                executor.spawn(async move {
                    let _span = ferripost_core::span(kind);
                    let hits = engine.search_until(&query, vector.as_deref(), &signal)?;
                    db.read(|conn| Ok(describe_hits(conn, &query.text, &hits)?))
                        .map_err(|_| AppError::Unavailable)
                })
            };
            let typed = executor.timer(TYPING_PAUSE);
            let by_words = search(None).await;
            let enough = |found: &Vec<FoundMail>| {
                found.iter().filter(|mail| mail.clear).count() >= SEARCH_LIMIT
            };
            let more = by_meaning && !by_words.as_ref().is_ok_and(enough);
            let _ = shell.update(cx, |shell, cx| shell.show_search(&by_words, more, cx));
            let Ok(by_words) = by_words else {
                return;
            };
            if !more {
                return;
            }
            typed.await;
            let vector = engine.embed_query(&query.text).await;
            let found = match vector.filter(|vector| !vector.is_empty()) {
                Some(vector) => search(Some(vector)).await.map(|all| refine(by_words, all)),
                None => Ok(by_words),
            };
            let _ = shell.update(cx, |shell, cx| shell.show_search(&found, false, cx));
        }));
    }

    fn show_search(
        &mut self,
        result: &Result<Vec<FoundMail>, AppError>,
        more: bool,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(found) => self.show_found(found, more, cx),
            Err(_) => {
                self.palette
                    .update(cx, |palette, cx| palette.show_hits(Vec::new(), false, cx));
                self.ferris_view.update(cx, |view, cx| {
                    view.set_hits(Vec::new(), false, true, cx);
                });
                self.read_failed(cx);
            }
        }
        cx.notify();
    }

    /// `more` says that the search still goes on.
    fn show_found(&mut self, found: &[FoundMail], more: bool, cx: &mut Context<Self>) {
        let semantic = found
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
                file: hit.file.clone(),
                confidence_clear: hit.clear,
            })
            .collect();
        self.ferris_view.update(cx, |view, cx| {
            view.set_hits(semantic, more && found.is_empty(), false, cx);
        });
        let palette_hits = found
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
                file: hit.file.clone(),
            })
            .collect();
        self.palette.update(cx, |palette, cx| {
            palette.show_hits(palette_hits, more, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(message_id: i64, clear: bool) -> FoundMail {
        FoundMail {
            message_id,
            thread_key: format!("t-{message_id}"),
            subject: None,
            from_name: None,
            from_addr: None,
            account_name: String::new(),
            special_use: None,
            date_ms: 0,
            excerpt: String::new(),
            file: None,
            clear,
        }
    }

    #[test]
    fn clear_hits_keep_their_places_when_more_arrives() {
        let by_words = vec![mail(1, true), mail(2, false), mail(3, true)];
        let all = vec![mail(9, true), mail(3, true), mail(2, true), mail(1, true)];
        let ids: Vec<i64> = refine(by_words, all)
            .iter()
            .map(|mail| mail.message_id)
            .collect();
        assert_eq!(ids, [1, 3, 9, 2]);
    }
}
