//! Pure state machine of Ferris view.
//!
//! The state machine from the design handoff:
//!   empty → typing(hits) → asking(streaming) → conversation(idle) → typing(follow-up)
//! The IPC calls (ai:chat, ferris:*) live in the host — here only pure,
//! testable transitions. No GPUI in this module. The unit tests live in the
//! [`super::ferris_state_tests`] sibling to keep this file small.

use ferripost_core::i18n::StringKey;

use super::ferris_markdown::cited_source_indices;

/// Which mailbox a hit or source lives in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mailbox {
    Inbox,
    Sent,
    Archive,
    Other,
}

impl Mailbox {
    pub fn label_key(self) -> StringKey {
        match self {
            Self::Inbox => StringKey::PalMailboxInbox,
            Self::Sent => StringKey::PalMailboxSent,
            Self::Archive => StringKey::PalMailboxArchive,
            Self::Other => StringKey::PalMailboxOther,
        }
    }
}

/// Role of one history message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FerrisRole {
    User,
    Assistant,
}

/// One source cited by an answer (port of `FerrisSource`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FerrisSource {
    pub index: u32,
    pub thread_key: String,
    pub subject: Option<String>,
    pub account_name: Option<String>,
    pub mailbox: Option<Mailbox>,
    pub date_ms: Option<i64>,
}

/// Message in the active history; `pending` marks a still-streaming answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FerrisMessage {
    pub role: FerrisRole,
    pub content: String,
    pub at_ms: i64,
    pub pending: bool,
    pub sources: Vec<FerrisSource>,
}

impl FerrisMessage {
    /// The source a `[n]` citation jumps to (click target mapping).
    pub fn citation_target(&self, n: u32) -> Option<&FerrisSource> {
        self.sources.iter().find(|s| s.index == n)
    }

    /// Sources shown under a finished answer: the cited ones when the answer
    /// cites any, otherwise the whole retrieved basket (port of `renderTurn`).
    /// A still-streaming answer shows none yet.
    pub fn shown_sources(&self) -> Vec<&FerrisSource> {
        if self.pending {
            return Vec::new();
        }
        let cited = cited_source_indices(&self.content);
        let cited_sources: Vec<&FerrisSource> = self
            .sources
            .iter()
            .filter(|s| cited.contains(&s.index))
            .collect();
        if cited_sources.is_empty() {
            self.sources.iter().collect()
        } else {
            cited_sources
        }
    }
}

/// A live local semantic-search hit (port of `SemanticSearchHit`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticHit {
    pub message_id: i64,
    pub thread_key: String,
    pub subject: String,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    pub account_name: String,
    pub mailbox: Mailbox,
    pub date_ms: i64,
    pub excerpt: String,
    pub confidence_clear: bool,
}

/// One completed turn handed to ai:chat as history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FerrisHistoryTurn {
    pub role: FerrisRole,
    pub content: String,
}

/// The derived phase — the view renders exclusively from it (port of `ferrisPhase`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FerrisPhase {
    Empty,
    Typing,
    Asking,
    Conversation,
}

pub fn ferris_phase(query: &str, asking: bool, message_count: usize) -> FerrisPhase {
    if asking {
        return FerrisPhase::Asking;
    }
    if !query.trim().is_empty() {
        return FerrisPhase::Typing;
    }
    if message_count > 0 {
        FerrisPhase::Conversation
    } else {
        FerrisPhase::Empty
    }
}

/// History for ai:chat: completed turns, capped at the contract limit
/// (port of `historyForAsk`: content sliced to 6000 chars, last 12 turns).
pub fn history_for_ask(messages: &[FerrisMessage]) -> Vec<FerrisHistoryTurn> {
    let turns: Vec<FerrisHistoryTurn> = messages
        .iter()
        .filter(|m| !m.pending && !m.content.trim().is_empty())
        .map(|m| FerrisHistoryTurn {
            role: m.role,
            content: m.content.chars().take(6000).collect(),
        })
        .collect();
    let skip = turns.len().saturating_sub(12);
    turns.into_iter().skip(skip).collect()
}

/// Enriches pushed sources with the live hits at question time
/// (port of `enrichSources`): subject only when missing, account/mailbox/date
/// always from the matching hit.
pub fn enrich_sources(sources: Vec<FerrisSource>, hits: &[SemanticHit]) -> Vec<FerrisSource> {
    sources
        .into_iter()
        .map(|mut source| {
            if let Some(hit) = hits.iter().find(|h| h.thread_key == source.thread_key) {
                if source.subject.is_none() {
                    source.subject = Some(hit.subject.clone());
                }
                source.account_name = Some(hit.account_name.clone());
                source.mailbox = Some(hit.mailbox);
                source.date_ms = Some(hit.date_ms);
            }
            source
        })
        .collect()
}

/// Why the drafting task (and with it Ferris's question row) is blocked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DraftBlock {
    Off,
    NoKey,
    LocalOnly,
    NoModel,
}

impl DraftBlock {
    pub fn note_key(self) -> StringKey {
        match self {
            Self::Off => StringKey::FerrisAskOff,
            Self::NoKey => StringKey::FerrisAskDisabled,
            Self::LocalOnly => StringKey::FerrisAskLocalOnly,
            Self::NoModel => StringKey::FerrisAskNoModel,
        }
    }
}

/// Readiness of Ferris's drafting provider, pushed by the host.
/// `None` means still loading — never asleep while loading.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FerrisReadiness {
    Ready,
    Blocked(DraftBlock),
}

/// Does the question row sleep, and what does its note say (port of `ferrisAskState`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FerrisAskState {
    pub asleep: bool,
    pub note_key: StringKey,
}

pub fn ferris_ask_state(status: Option<FerrisReadiness>) -> FerrisAskState {
    match status {
        None | Some(FerrisReadiness::Ready) => FerrisAskState {
            asleep: false,
            note_key: StringKey::FerrisAskNote,
        },
        Some(FerrisReadiness::Blocked(block)) => FerrisAskState {
            asleep: true,
            note_key: block.note_key(),
        },
    }
}

/// Ferris view state (port of the zustand `useFerris` store). Pure data and
/// transitions; the view renders from it and the host performs the IPC.
#[derive(Default)]
pub struct FerrisStore {
    query: String,
    sel_conversation_id: Option<i64>,
    messages: Vec<FerrisMessage>,
    asking: bool,
    ask_seq: u64,
    chat_id: Option<String>,
    ask_error: Option<String>,
    context_hits: Vec<SemanticHit>,
}

impl FerrisStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn messages(&self) -> &[FerrisMessage] {
        &self.messages
    }
    pub fn asking(&self) -> bool {
        self.asking
    }
    pub fn ask_error(&self) -> Option<&str> {
        self.ask_error.as_deref()
    }
    pub fn chat_id(&self) -> Option<&str> {
        self.chat_id.as_deref()
    }
    pub fn ask_seq(&self) -> u64 {
        self.ask_seq
    }
    pub fn sel_conversation_id(&self) -> Option<i64> {
        self.sel_conversation_id
    }
    pub fn context_hits(&self) -> &[SemanticHit] {
        &self.context_hits
    }

    pub fn phase(&self) -> FerrisPhase {
        ferris_phase(&self.query, self.asking, self.messages.len())
    }

    /// Draft text in the input field (search and question at once).
    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.ask_error = None;
    }

    /// Asks a question: appends the user turn + streaming answer and returns
    /// the history for ai:chat (history BEFORE this question). `None` when a
    /// question is already running or the question is empty.
    pub fn begin_ask(
        &mut self,
        question: &str,
        hits: Vec<SemanticHit>,
        now_ms: i64,
    ) -> Option<Vec<FerrisHistoryTurn>> {
        let q = question.trim();
        if q.is_empty() || self.asking {
            return None;
        }
        let history = history_for_ask(&self.messages);
        self.messages.push(FerrisMessage {
            role: FerrisRole::User,
            content: q.to_owned(),
            at_ms: now_ms,
            pending: false,
            sources: Vec::new(),
        });
        self.messages.push(FerrisMessage {
            role: FerrisRole::Assistant,
            content: String::new(),
            at_ms: now_ms,
            pending: true,
            sources: Vec::new(),
        });
        self.query.clear();
        self.asking = true;
        self.ask_seq += 1;
        self.chat_id = None;
        self.ask_error = None;
        self.context_hits = hits;
        Some(history)
    }

    /// Adopts the chat id of the running request; a stale seq or a request
    /// that is not running is ignored.
    pub fn set_chat_id(&mut self, chat_id: &str, seq: Option<u64>) {
        if let Some(seq) = seq
            && seq != self.ask_seq
        {
            return;
        }
        if !self.asking {
            return;
        }
        self.chat_id = Some(chat_id.to_owned());
    }

    /// Applies a streaming chunk; foreign chat ids are ignored.
    pub fn apply_chunk(
        &mut self,
        chat_id: &str,
        chunk: &str,
        sources: Option<Vec<FerrisSource>>,
        done: bool,
        error: Option<&str>,
    ) {
        if self.chat_id.as_deref() != Some(chat_id) {
            return;
        }
        if let Some(message) = error {
            self.fail_ask(message, None);
            return;
        }
        let Some(last) = self.messages.last_mut() else {
            return;
        };
        if last.role != FerrisRole::Assistant || !last.pending {
            return;
        }
        last.content.push_str(chunk);
        if let Some(sources) = sources {
            last.sources = enrich_sources(sources, &self.context_hits);
        }
        last.pending = !done;
        if done {
            self.asking = false;
            self.chat_id = None;
        }
    }

    /// Removes the pending assistant turn and its user question; returns the
    /// removed question text.
    fn remove_pending_exchange(&mut self) -> Option<String> {
        let pending_index = self
            .messages
            .iter()
            .rposition(|m| m.role == FerrisRole::Assistant && m.pending)?;
        self.messages.remove(pending_index);
        if pending_index > 0 {
            let user_index = pending_index - 1;
            if self.messages[user_index].role == FerrisRole::User {
                let question = self.messages[user_index].content.clone();
                self.messages.remove(user_index);
                return Some(question);
            }
        }
        None
    }

    /// Abort/error: question back into the input field, nothing is saved.
    pub fn fail_ask(&mut self, message: &str, seq: Option<u64>) {
        if let Some(seq) = seq
            && seq != self.ask_seq
        {
            return;
        }
        let question = self.remove_pending_exchange();
        self.asking = false;
        self.chat_id = None;
        self.ask_error = Some(message.to_owned());
        if self.query.is_empty()
            && let Some(question) = question
        {
            self.query = question;
        }
    }

    /// Cancel button: the running question vanishes without a trace — question
    /// back into the field, history as before asking, no error shown.
    pub fn cancel_ask(&mut self) {
        let question = self.remove_pending_exchange();
        self.asking = false;
        self.chat_id = None;
        self.ask_error = None;
        if self.query.is_empty()
            && let Some(question) = question
        {
            self.query = question;
        }
    }

    /// After ferris:save: adopts the id of the persisted conversation.
    pub fn set_saved(&mut self, id: i64) {
        self.sel_conversation_id = Some(id);
    }

    /// Loads a persisted conversation into the sheet.
    pub fn open_conversation(&mut self, id: i64, messages: Vec<FerrisMessage>) {
        self.sel_conversation_id = Some(id);
        self.messages = messages;
        self.query.clear();
        self.asking = false;
        self.ask_seq += 1;
        self.chat_id = None;
        self.ask_error = None;
        self.context_hits.clear();
    }

    /// n / NEW QUESTION: back to the empty state.
    pub fn new_question(&mut self) {
        self.sel_conversation_id = None;
        self.messages.clear();
        self.query.clear();
        self.asking = false;
        self.ask_seq += 1;
        self.chat_id = None;
        self.ask_error = None;
        self.context_hits.clear();
    }
}
