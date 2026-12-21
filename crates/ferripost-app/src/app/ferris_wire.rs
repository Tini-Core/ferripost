//! Ferris chat wiring: Ferris view's questions dispatch through the configured
//! AI provider (honoring the live `local_only` / `AiPolicy` gates), thread
//! jumps open the cited mail, and CancelAsk drops the streaming task.
//!
//! Review 4 P1-6 fixes: `ChatEngine::ask_stream` runs on the shared Tokio
//! runtime (GPUI's foreground executor has no Tokio reactor — reqwest would
//! panic), deltas stream incrementally to the UI over a tokio mpsc channel,
//! history is supplied as distinct provider turns, and locality is verified
//! for local Ollama-style profiles so `AiPolicy::Local` permits protected
//! mail. Without a usable provider Ferris fails honestly.
//!
//! The conversations pane (`ferris_conversations`) is wired here too: open /
//! new / delete run against the shared SQLCipher database (the same
//! `ferris_conversations` table the previous client uses), a finished answer is
//! saved once its stream completes, and the retrieved sources of a question
//! are pushed into the view so `[n]` citations and the SOURCES card work.

use std::sync::Arc;
use std::time::Duration;

use ferripost_ai::providers::{ApiStyle, LlmMessage, Role, registry::is_loopback_url};
use ferripost_ai::triage::ChatComplete;
use ferripost_core::{AccountId, TargetLocality};
use ferripost_db::DbHandle;
use gpui::Context;

use crate::shell::{Shell, ShellView};
use crate::views::{
    FerrisConversationRow, FerrisConversationsEvent, FerrisHistoryTurn, FerrisMessage, FerrisPhase,
    FerrisRole, FerrisSource, FerrisViewEvent, Mailbox,
};

/// One message on the stream channel: a text delta or the retrieved sources
/// of the question (pushed once before the answer streams).
enum StreamMsg {
    Delta(String),
    Sources(Vec<FerrisSource>),
}

// ----- ferris_conversations persistence ---

fn mailbox_str(mailbox: Mailbox) -> &'static str {
    match mailbox {
        Mailbox::Inbox => "inbox",
        Mailbox::Sent => "sent",
        Mailbox::Archive => "archive",
        Mailbox::Other => "other",
    }
}

fn mailbox_from_str(raw: &str) -> Option<Mailbox> {
    match raw {
        "inbox" => Some(Mailbox::Inbox),
        "sent" => Some(Mailbox::Sent),
        "archive" => Some(Mailbox::Archive),
        "other" => Some(Mailbox::Other),
        _ => None,
    }
}

/// Serializes one message in the shared `{role, content, at?, sources?}`
/// shape (camelCase source keys, like the original renderer writes).
fn message_to_json(message: &FerrisMessage) -> serde_json::Value {
    let sources: Vec<serde_json::Value> = message
        .sources
        .iter()
        .map(|source| {
            serde_json::json!({
                "index": source.index,
                "threadKey": source.thread_key,
                "subject": source.subject,
                "accountName": source.account_name,
                "mailbox": source.mailbox.map(mailbox_str),
                "date": source.date_ms,
            })
        })
        .collect();
    serde_json::json!({
        "role": match message.role {
            FerrisRole::User => "user",
            FerrisRole::Assistant => "assistant",
        },
        "content": message.content,
        "at": message.at_ms,
        "sources": sources,
    })
}

fn message_from_json(value: &serde_json::Value) -> Option<FerrisMessage> {
    let role = match value.get("role")?.as_str()? {
        "user" => FerrisRole::User,
        "assistant" => FerrisRole::Assistant,
        _ => return None,
    };
    let content = value.get("content")?.as_str()?.to_owned();
    let at_ms = value.get("at").and_then(|at| at.as_i64()).unwrap_or(0);
    let sources = value
        .get("sources")
        .and_then(|sources| sources.as_array())
        .map(|sources| {
            sources
                .iter()
                .filter_map(|source| {
                    Some(FerrisSource {
                        index: u32::try_from(source.get("index")?.as_i64()?).ok()?,
                        thread_key: source.get("threadKey")?.as_str()?.to_owned(),
                        subject: source
                            .get("subject")
                            .and_then(|subject| subject.as_str())
                            .map(str::to_owned),
                        account_name: source
                            .get("accountName")
                            .and_then(|name| name.as_str())
                            .map(str::to_owned),
                        mailbox: source
                            .get("mailbox")
                            .and_then(|mailbox| mailbox.as_str())
                            .and_then(mailbox_from_str),
                        date_ms: source.get("date").and_then(|date| date.as_i64()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(FerrisMessage {
        role,
        content,
        at_ms,
        pending: false,
        sources,
    })
}

fn messages_from_json(json: &str) -> Vec<FerrisMessage> {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|value| value.as_array().cloned())
        .map(|items| items.iter().filter_map(message_from_json).collect())
        .unwrap_or_default()
}

/// First sentence of an answer for the gist line of the conversation list
/// (port of `answerGist`): markdown markers stripped, sentence end or line
/// break terminates, overlong sentences are truncated.
fn answer_gist(content: &str) -> Option<String> {
    let mut plain = String::with_capacity(content.len());
    let mut chars = content.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' | '`' => {
                // Drop markdown emphasis/code markers and their closers.
                if chars.peek() == Some(&c) {
                    chars.next();
                }
            }
            '#' => {
                // Heading marker at a line start: skip the run of #'s.
                while chars.peek() == Some(&'#') {
                    chars.next();
                }
            }
            _ => plain.push(c),
        }
    }
    let flat: String = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let flat = flat.trim();
    if flat.is_empty() {
        return None;
    }
    let sentence = flat
        .find(|c: char| ['.', '!', '?', '…'].contains(&c))
        .map(|end| &flat[..=end])
        .unwrap_or(flat);
    let sentence = sentence.trim_end();
    if sentence.chars().count() > 160 {
        let truncated: String = sentence.chars().take(159).collect();
        Some(format!("{}…", truncated.trim_end()))
    } else {
        Some(sentence.to_owned())
    }
}

/// All conversations, newest first — gist from Ferris's first answer.
fn list_conversations(db: &DbHandle) -> Vec<FerrisConversationRow> {
    db.read(|conn| {
        let mut stmt =
            conn.prepare("SELECT id, title, messages_json, updated_at FROM ferris_conversations ORDER BY updated_at DESC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
    })
    .unwrap_or_default()
    .into_iter()
    .map(|(id, title, messages_json, updated_at_ms)| {
        let gist = messages_from_json(&messages_json)
            .iter()
            .find(|message| message.role == FerrisRole::Assistant)
            .and_then(|message| answer_gist(&message.content));
        FerrisConversationRow {
            id,
            title,
            answer_gist: gist,
            updated_at_ms,
        }
    })
    .collect()
}

/// A conversation's history; `None` if it no longer exists.
fn load_conversation(db: &DbHandle, id: i64) -> Option<Vec<FerrisMessage>> {
    use rusqlite::OptionalExtension;
    db.read(|conn| {
        conn.query_row(
            "SELECT messages_json FROM ferris_conversations WHERE id = ?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()
    })
    .ok()
    .flatten()
    .map(|json| messages_from_json(&json))
}

/// Upsert: without id (or with an orphaned id) a new row is created.
fn save_conversation(
    db: &DbHandle,
    id: Option<i64>,
    title: &str,
    messages: &[FerrisMessage],
) -> Option<i64> {
    let now = chrono::Local::now().timestamp_millis();
    let json = serde_json::to_string(
        &messages
            .iter()
            .map(message_to_json)
            .collect::<Vec<serde_json::Value>>(),
    )
    .ok()?;
    db.write(|tx| {
        if let Some(id) = id {
            let updated = tx.execute(
                "UPDATE ferris_conversations SET title = ?1, messages_json = ?2, updated_at = ?3 WHERE id = ?4",
                rusqlite::params![title, json, now, id],
            )?;
            if updated > 0 {
                return Ok(id);
            }
        }
        tx.execute(
            "INSERT INTO ferris_conversations (title, messages_json, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            rusqlite::params![title, json, now],
        )?;
        Ok(tx.last_insert_rowid())
    })
    .ok()
}

fn delete_conversation(db: &DbHandle, id: i64) -> bool {
    db.write(|tx| tx.execute("DELETE FROM ferris_conversations WHERE id = ?1", [id]))
        .map(|changed| changed > 0)
        .unwrap_or(false)
}

// ----- shell wiring ----------------------------------------------------------

impl Shell {
    /// Subscribes to Ferris view's events.
    pub(crate) fn connect_ferris(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.ferris_view.read(cx).dictation(),
            |shell, _, _: &crate::composer::DictationEvent, _| shell.stop_dictation(),
        )
        .detach();
        cx.subscribe(&self.ferris_view, |shell, view, event, cx| match event {
            FerrisViewEvent::JumpToThread { thread_key, .. } => {
                shell.jump_to_thread(thread_key, cx);
            }
            FerrisViewEvent::OpenIntelSettings => {
                shell.set_view(ShellView::Settings, cx);
            }
            FerrisViewEvent::Ask { question, history } => {
                // Readiness is evaluated FRESH at ask time — the pushed
                // state only drives the row's display. A blocked ferris opens
                // Settings → Ferris instead of spending tokens; the question
                // returns to the field untouched.
                let blocked = {
                    let settings = shell.settings.read(cx);
                    matches!(
                        ferris_readiness(
                            settings.registry.as_deref(),
                            settings.state.local_only,
                            shell.services.vault(),
                        ),
                        Some(crate::views::FerrisReadiness::Blocked(_))
                    )
                };
                if blocked {
                    shell.push_ferris_status(cx);
                    view.update(cx, |v, cx| v.cancel_ask(cx));
                    shell.set_view(ShellView::Settings, cx);
                } else {
                    shell.dispatch_ask(view, question.clone(), history.clone(), cx);
                }
            }
            FerrisViewEvent::CancelAsk => {
                // Dropping the task cancels the stream at the next await.
                shell.ferris_task = None;
            }
            FerrisViewEvent::DictateRequested => shell.toggle_dictation(cx),
        })
        .detach();
        cx.subscribe(
            &self.ferris_conversations,
            |shell, _, event: &FerrisConversationsEvent, cx| match event {
                FerrisConversationsEvent::OpenRequested { id } => {
                    shell.open_ferris_conversation(*id, cx);
                }
                FerrisConversationsEvent::NewRequested => shell.new_ferris_conversation(cx),
                FerrisConversationsEvent::DeleteRequested { id } => {
                    shell.delete_ferris_conversation(*id, cx);
                }
            },
        )
        .detach();
        self.reload_ferris_conversations(cx);
        self.push_ferris_status(cx);
        self.drive_ferris_caret(cx);
    }

    /// Pushes the persisted conversation list into the pane.
    pub(crate) fn reload_ferris_conversations(&mut self, cx: &mut Context<Self>) {
        let rows = list_conversations(self.services.db());
        self.ferris_conversations
            .update(cx, |pane, cx| pane.set_rows(rows, cx));
    }

    /// Opens a persisted conversation in the sheet.
    fn open_ferris_conversation(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(messages) = load_conversation(self.services.db(), id) else {
            self.reload_ferris_conversations(cx);
            return;
        };
        self.ferris_view
            .update(cx, |view, cx| view.open_conversation(id, messages, cx));
        self.ferris_conversations
            .update(cx, |pane, cx| pane.set_open_id(Some(id), cx));
    }

    /// `+ New`: back to the empty question state.
    fn new_ferris_conversation(&mut self, cx: &mut Context<Self>) {
        self.ferris_view
            .update(cx, |view, cx| view.new_question(cx));
        self.ferris_conversations
            .update(cx, |pane, cx| pane.set_open_id(None, cx));
    }

    /// Deletes a conversation; when it was open, the sheet returns to the
    /// empty question state.
    fn delete_ferris_conversation(&mut self, id: i64, cx: &mut Context<Self>) {
        delete_conversation(self.services.db(), id);
        let was_open = self.ferris_view.read(cx).store().sel_conversation_id() == Some(id);
        self.reload_ferris_conversations(cx);
        if was_open {
            self.new_ferris_conversation(cx);
        }
    }

    /// Pushes the live ask readiness and the search index status into the
    /// Ferris view (footer + sleeping question row).
    pub(crate) fn push_ferris_status(&mut self, cx: &mut Context<Self>) {
        let (readiness, index_status) = {
            let settings = self.settings.read(cx);
            let local_only = settings.state.local_only;
            let registry = settings.registry.clone();
            let readiness =
                ferris_readiness(registry.as_deref(), local_only, self.services.vault());
            let index_status = ferris_index_status(self.services.db());
            (readiness, index_status)
        };
        self.ferris_view.update(cx, |view, cx| {
            view.set_ask_readiness(readiness, cx);
            view.set_index_status(index_status, cx);
        });
    }

    /// Drives the streaming caret blink: one process-lifetime timer that
    /// ticks the view while an answer streams.
    fn drive_ferris_caret(&mut self, cx: &mut Context<Self>) {
        let view = self.ferris_view.clone();
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(530))
                    .await;
                let ticked = view.update(cx, |view, cx| {
                    if view.phase() == FerrisPhase::Asking {
                        view.tick_caret(cx);
                    }
                });
                if ticked.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Dispatches an Ferris question through the configured provider. Without a
    /// usable provider (or when the policy denies the dispatch) Ferris fails
    /// honestly — no faked answer, no silent fizzle.
    ///
    /// P1-6: the stream runs on the shared Tokio runtime (reqwest needs a
    /// reactor); deltas arrive over a tokio mpsc channel and are applied to
    /// the UI incrementally as they arrive.
    fn dispatch_ask(
        &mut self,
        view: gpui::Entity<crate::views::FerrisView>,
        question: String,
        history: Vec<FerrisHistoryTurn>,
        cx: &mut Context<Self>,
    ) {
        let settings = self.settings.read(cx);
        let local_only = settings.state.local_only;
        let registry = settings.registry.clone();
        let vault = self.services.vault().clone();

        let (preferred_profile, preferred_model) = self
            .services
            .db()
            .read(|conn| {
                let p = ferripost_db::repos::get_setting(conn, "ai.draftProfile")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let m = ferripost_db::repos::get_setting(conn, "ai.draftModel")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Ok((p, m))
            })
            .unwrap_or_default();

        // Resolve a dispatchable profile + client: prefer `ai.draftProfile`,
        // then fall back to other eligible profiles. Local-only forbids remote
        // endpoints; a remote profile needs a stored key in the vault.
        let resolved = registry.and_then(|registry| {
            let mut profiles = registry.list_profiles().ok()?;
            if !preferred_profile.is_empty()
                && let Some(pos) = profiles.iter().position(|p| p.id == preferred_profile)
            {
                let pref = profiles.remove(pos);
                profiles.insert(0, pref);
            }
            for profile in profiles {
                if local_only && !(profile.is_local && is_loopback_url(&profile.base_url)) {
                    continue;
                }
                if !profile.is_local {
                    let secret_key = ferripost_ai::providers::registry::profile_secret_key(
                        &ferripost_ai::providers::registry::AiProfileLike::from(&profile),
                    );
                    if vault.get(&secret_key).ok().flatten().is_none() {
                        continue;
                    }
                }
                let model = if profile.id == preferred_profile && !preferred_model.trim().is_empty()
                {
                    preferred_model.trim().to_owned()
                } else {
                    profile.name.clone()
                };
                let client: Result<Arc<dyn ChatComplete>, _> = match profile.api_style {
                    ApiStyle::Chat => registry
                        .chat_client(&profile.id, &model)
                        .map(|c| Arc::new(c) as Arc<dyn ChatComplete>),
                    ApiStyle::Responses => registry
                        .responses_client(&profile.id, &model)
                        .map(|c| Arc::new(c) as Arc<dyn ChatComplete>),
                };
                if let Ok(client) = client {
                    return Some((profile, model, client));
                }
            }
            None
        });

        let Some((profile, model, client)) = resolved else {
            let message = if local_only {
                view.read(cx).env().label(
                    "Kein lokales Modell konfiguriert. Richte eines in den Ferris-Einstellungen ein.",
                    "No local model configured. Set one up in Ferris settings.",
                )
            } else {
                view.read(cx).env().label(
                    "Kein KI-Anbieter konfiguriert. Richte einen in den Ferris-Einstellungen ein.",
                    "No AI provider configured. Set one up in Ferris settings.",
                )
            };
            let message = message.to_owned();
            view.update(cx, |view, cx| view.fail_ask(&message, None, cx));
            return;
        };
        self.stream_ask(client, &profile, &model, question, history, cx);
    }

    pub(super) fn stream_ask(
        &mut self,
        client: Arc<dyn ChatComplete>,
        profile: &ferripost_ai::providers::AiProfile,
        model: &str,
        question: String,
        history: Vec<FerrisHistoryTurn>,
        cx: &mut Context<Self>,
    ) {
        let view = self.ferris_view.clone();
        let list = self.inbox_list.read(cx);
        let selected = list
            .rows
            .iter()
            .find(|row| Some(&row.thread_key) == list.selected_key.as_ref())
            .and_then(|row| i64::try_from(row.account_id).ok())
            .or_else(|| {
                self.compose_sheet
                    .read(cx)
                    .from_picker()
                    .read(cx)
                    .selected_id()
            })
            // Account fallback: with no inbox thread selected the first
            // connected account answers (Ferris is not mailbox-bound).
            .or_else(|| self.accounts.first().map(|account| account.id));
        let Some((account, runtime)) = selected
            .and_then(|id| AccountId::try_from(id).ok())
            .zip(self.services.tokio())
        else {
            view.update(cx, |v, cx| {
                v.fail_ask(
                    v.env().label(
                        "Konto oder KI-Dienst nicht verfügbar.",
                        "Account or AI service unavailable.",
                    ),
                    None,
                    cx,
                )
            });
            return;
        };
        let locality = if profile.is_local && is_loopback_url(&profile.base_url) {
            TargetLocality::Local
        } else {
            TargetLocality::Remote
        };
        let history = history
            .into_iter()
            .map(|turn| LlmMessage {
                role: match turn.role {
                    crate::views::FerrisRole::User => Role::User,
                    crate::views::FerrisRole::Assistant => Role::Assistant,
                },
                content: turn.content,
            })
            .collect();
        let engine = ferripost_ai::chat::ChatEngine::new(self.services.db().clone(), client, model)
            .with_target_locality(locality)
            .with_history(history);
        let seq = view.read(cx).store().ask_seq();
        let chat_id = seq.to_string();
        view.update(cx, |v, cx| v.set_chat_id(&chat_id, Some(seq), cx));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let worker = runtime.spawn(async move {
            // The retrieved basket of the question: the [n] citation targets
            // and the SOURCES card below the finished answer.
            if let Ok(messages) = engine.retrieve(account, &question).await {
                let sources: Vec<FerrisSource> = messages
                    .iter()
                    .enumerate()
                    .map(|(i, message)| FerrisSource {
                        index: u32::try_from(i + 1).unwrap_or(u32::MAX),
                        thread_key: message.thread_key.clone(),
                        subject: message.subject.clone(),
                        account_name: None,
                        mailbox: None,
                        date_ms: message.date,
                    })
                    .collect();
                if !sources.is_empty() {
                    let _ = tx.send(StreamMsg::Sources(sources));
                }
            }
            engine
                .ask_stream(
                    account,
                    &question,
                    &mut |delta| {
                        let _ = tx.send(StreamMsg::Delta(delta.to_owned()));
                    },
                    &cancel,
                )
                .await
        });
        let db = self.services.db().clone();
        let pane = self.ferris_conversations.clone();
        self.ferris_task = Some(cx.spawn(async move |_, cx| {
            let _guard = guard;
            let mut streamed = false;
            while let Some(message) = rx.recv().await {
                let applied = match message {
                    StreamMsg::Delta(delta) => {
                        streamed |= !delta.is_empty();
                        view.update(cx, |v, cx| {
                            v.apply_chunk(&chat_id, &delta, None, false, None, cx)
                        })
                    }
                    StreamMsg::Sources(sources) => view.update(cx, |v, cx| {
                        v.apply_chunk(&chat_id, "", Some(sources), false, None, cx)
                    }),
                };
                if applied.is_err() {
                    return;
                }
            }
            let result = worker.await;
            let finished = view.update(cx, |v, cx| match result {
                Ok(Ok(answer)) => {
                    v.apply_chunk(
                        &chat_id,
                        if streamed { "" } else { &answer },
                        None,
                        true,
                        None,
                        cx,
                    );
                    true
                }
                _ => {
                    v.fail_ask(
                        v.env().label("Anfrage fehlgeschlagen.", "Request failed."),
                        Some(seq),
                        cx,
                    );
                    false
                }
            });
            let Ok(true) = finished else { return };
            // Persist the finished exchange (port of the ai:chatChunk
            // done-handler): title from the first question, pending flags
            // are pure view state and never saved.
            let saved = view.update(cx, |v, _| {
                let messages = v.store().messages();
                let title = messages
                    .iter()
                    .find(|m| m.role == FerrisRole::User)
                    .map(|m| m.content.chars().take(500).collect::<String>());
                let answer = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == FerrisRole::Assistant);
                match (title, answer) {
                    (Some(title), Some(answer)) if !answer.content.trim().is_empty() => {
                        Some((title, messages.to_vec(), v.store().sel_conversation_id()))
                    }
                    _ => None,
                }
            });
            let Ok(Some((title, messages, open_id))) = saved else {
                return;
            };
            let Some(id) = save_conversation(&db, open_id, &title, &messages) else {
                return;
            };
            let _ = view.update(cx, |v, cx| v.set_saved(id, cx));
            let _ = pane.update(cx, |pane, cx| {
                pane.set_open_id(Some(id), cx);
                pane.set_rows(list_conversations(&db), cx);
            });
        }));
    }
}

/// Ferris's drafting readiness for the question row (port of `ferrisAskState`
/// over the configured profiles): ready when a dispatchable profile exists,
/// otherwise the honest block reason.
fn ferris_readiness(
    registry: Option<&ferripost_ai::providers::registry::ProfileRegistry>,
    local_only: bool,
    vault: &Arc<dyn ferripost_db::vault::SecretVault>,
) -> Option<crate::views::FerrisReadiness> {
    use crate::views::{DraftBlock, FerrisReadiness};
    let registry = registry?;
    let profiles = registry.list_profiles().ok()?;
    if profiles.is_empty() {
        return Some(FerrisReadiness::Blocked(DraftBlock::NoModel));
    }
    let mut any_remote_key = false;
    for profile in &profiles {
        let local = profile.is_local && is_loopback_url(&profile.base_url);
        if local_only && !local {
            continue;
        }
        if local {
            return Some(FerrisReadiness::Ready);
        }
        let secret_key = ferripost_ai::providers::registry::profile_secret_key(
            &ferripost_ai::providers::registry::AiProfileLike::from(profile),
        );
        if vault.get(&secret_key).ok().flatten().is_some() {
            any_remote_key = true;
        }
    }
    if local_only {
        Some(FerrisReadiness::Blocked(DraftBlock::LocalOnly))
    } else if any_remote_key {
        Some(FerrisReadiness::Ready)
    } else {
        Some(FerrisReadiness::Blocked(DraftBlock::NoKey))
    }
}

/// The footer index status: searchable messages (with a plain-text body) and
/// their coverage of all messages.
fn ferris_index_status(db: &DbHandle) -> Option<crate::views::FerrisIndexStatus> {
    db.read(|conn| {
        let total = conn.query_row("SELECT COUNT(*) FROM messages", [], |row| {
            row.get::<_, i64>(0)
        })?;
        let searchable = conn.query_row(
            "SELECT COUNT(*) FROM messages m WHERE EXISTS (SELECT 1 FROM message_bodies b WHERE b.message_id = m.id AND length(trim(b.text_plain)) > 0)",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        Ok((total, searchable))
    })
    .ok()
    .map(|(total, searchable)| {
        let total = u64::try_from(total).unwrap_or(0);
        let searchable = u64::try_from(searchable).unwrap_or(0);
        crate::views::FerrisIndexStatus {
            searchable_messages: searchable,
            coverage_percent: if total == 0 {
                100
            } else {
                u8::try_from((searchable.saturating_mul(100)) / total.max(1)).unwrap_or(100)
            },
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: FerrisRole, content: &str) -> FerrisMessage {
        FerrisMessage {
            role,
            content: content.to_owned(),
            at_ms: 1_000,
            pending: false,
            sources: Vec::new(),
        }
    }

    #[test]
    fn gist_strips_markdown_and_truncates() {
        assert_eq!(answer_gist(""), None);
        assert_eq!(answer_gist("   "), None);
        assert_eq!(
            answer_gist("**Three** invoices — Hetzner, Adobe and a DB ticket."),
            Some("Three invoices — Hetzner, Adobe and a DB ticket.".to_owned())
        );
        // Sentence end terminates the gist.
        assert_eq!(
            answer_gist("First sentence. Second sentence."),
            Some("First sentence.".to_owned())
        );
        // Overlong sentences are truncated at 160 chars.
        let long = format!("{} tail", "x".repeat(200));
        let gist = answer_gist(&long).expect("gist");
        assert!(gist.ends_with('…'));
        assert!(gist.chars().count() <= 161);
    }

    #[test]
    fn conversation_roundtrip_preserves_messages_and_sources() {
        let db = DbHandle::open_in_memory().expect("in-memory db");
        let mut sources_message = message(FerrisRole::Assistant, "See [1].");
        sources_message.sources.push(FerrisSource {
            index: 1,
            thread_key: "thread-1".to_owned(),
            subject: Some("Invoice".to_owned()),
            account_name: Some("Work".to_owned()),
            mailbox: Some(Mailbox::Inbox),
            date_ms: Some(1_700_000_000_000),
        });
        let messages = vec![message(FerrisRole::User, "Any invoices?"), sources_message];

        // Save without id creates a row; the list shows title + gist.
        let id = save_conversation(&db, None, "Any invoices?", &messages).expect("save");
        let rows = list_conversations(&db);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].title, "Any invoices?");
        assert_eq!(rows[0].answer_gist.as_deref(), Some("See [1]."));

        // Load roundtrips roles, content and sources.
        let loaded = load_conversation(&db, id).expect("load");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].role, FerrisRole::User);
        assert_eq!(loaded[0].content, "Any invoices?");
        assert_eq!(loaded[1].sources.len(), 1);
        assert_eq!(loaded[1].sources[0].thread_key, "thread-1");
        assert_eq!(loaded[1].sources[0].mailbox, Some(Mailbox::Inbox));
        assert!(!loaded[1].pending, "pending is pure view state");

        // Upsert with the id updates in place; an orphaned id inserts anew.
        let updated =
            save_conversation(&db, Some(id), "Any invoices?", &messages[..1]).expect("update");
        assert_eq!(updated, id);
        assert_eq!(list_conversations(&db).len(), 1);
        let recreated = save_conversation(&db, Some(999), "Orphan", &messages).expect("recreate");
        assert_ne!(recreated, 999);
        assert_eq!(list_conversations(&db).len(), 2);

        // Delete removes the row.
        assert!(delete_conversation(&db, id));
        assert!(!delete_conversation(&db, id));
        assert_eq!(list_conversations(&db).len(), 1);
        assert!(load_conversation(&db, id).is_none());
    }

    #[test]
    fn corrupt_messages_json_loads_empty() {
        let db = DbHandle::open_in_memory().expect("in-memory db");
        db.write(|tx| {
            tx.execute(
                "INSERT INTO ferris_conversations (title, messages_json, created_at, updated_at) VALUES ('Broken', 'not json', 1, 1)",
                [],
            )
        })
        .expect("seed");
        let rows = list_conversations(&db);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].answer_gist, None);
        assert_eq!(load_conversation(&db, rows[0].id), Some(Vec::new()));
    }
}
