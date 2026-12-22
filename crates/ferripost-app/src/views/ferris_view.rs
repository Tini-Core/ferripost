//! Ferris view:
//! search and ask share ONE input field at the sheet header. Typing yields
//! free, local live hits; only ↵ on the question row spends tokens
//! (ai:chat streaming). Replaces ChatView.
//!
//! The pure state machine lives in [`super::ferris_state`]; the native GPUI
//! rendering lives in the [`render`] child module (split out to keep every
//! file well under the crate's 800-line limit). Text entry goes through
//! [`FerrisView::set_query`]/[`FerrisView::insert_text`] (the IME
//! `EntityInputHandler` wiring is a follow-up, as in the composer).

use ferripost_core::i18n::{self, StringKey};
use gpui::{AppContext as _, Context, Entity, FocusHandle, ScrollHandle, actions};

use crate::composer::{ComposerEnv, DictationStrip};

use super::ferris_state::{
    FerrisAskState, FerrisHistoryTurn, FerrisMessage, FerrisPhase, FerrisReadiness, FerrisRole,
    FerrisSource, FerrisStore, Mailbox, SemanticHit, ferris_ask_state,
};

mod render;

actions!(
    ferripost,
    [
        FerrisViewMoveUp,
        FerrisViewMoveDown,
        FerrisViewSubmit,
        FerrisViewClearQuery,
        FerrisViewDictate
    ]
);

/// Events the view emits to its host (IPC wiring lives at the composition root).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FerrisViewEvent {
    /// ↵ on the question row: spend tokens on ai:chat.
    Ask {
        question: String,
        history: Vec<FerrisHistoryTurn>,
    },
    /// Cancel button while an answer streams.
    CancelAsk,
    /// A hit row, source row or `[n]` citation was activated.
    JumpToThread {
        thread_key: String,
        mailbox: Option<Mailbox>,
    },
    /// The sleeping ferris's note was activated: open Settings → Ferris.
    OpenIntelSettings,
    /// ⌘D or the mic button: start/stop dictating the query.
    DictateRequested,
}

impl gpui::EventEmitter<FerrisViewEvent> for FerrisView {}

/// Index status for the footer (port of the search index status line).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FerrisIndexStatus {
    pub searchable_messages: u64,
    pub coverage_percent: u8,
}

/// Live hits shown while typing (port of the `slice(0, 8)` cap).
pub const MAX_VISIBLE_HITS: usize = 8;
/// Question length cap (port of `maxLength={2000}`).
pub const MAX_QUERY_CHARS: usize = 2000;

pub struct FerrisView {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    store: FerrisStore,
    hits: Vec<SemanticHit>,
    hits_pending: bool,
    search_error: bool,
    ask_state: FerrisAskState,
    index_status: Option<FerrisIndexStatus>,
    /// Selection over [question row, …hits] — the question row is index 0.
    active_entry: usize,
    caret_visible: bool,
    /// Wall clock, pushed by the host (drives timestamps and time labels).
    now_ms: i64,
    dictation: Entity<DictationStrip>,
    /// Vertical scroll of the answer/hit body.
    pub(crate) scroll: ScrollHandle,
}

impl FerrisView {
    pub fn new(env: ComposerEnv, cx: &mut Context<Self>) -> Self {
        // ↑↓ move the selection, ↵ runs it, ⌘D dictates. Esc clears a non-empty
        // field through FerrisViewClearQuery and propagates to the shell cascade
        // when the field is empty (the action handler decides).
        // The shell re-scopes these bindings when it mounts the view; `n`
        // (new question) stays on the host keymap so typing never swallows it.
        cx.bind_keys([
            gpui::KeyBinding::new("up", FerrisViewMoveUp, Some("FerrisQuery")),
            gpui::KeyBinding::new("down", FerrisViewMoveDown, Some("FerrisQuery")),
            gpui::KeyBinding::new("enter", FerrisViewSubmit, Some("FerrisQuery")),
            gpui::KeyBinding::new("escape", FerrisViewClearQuery, Some("FerrisQuery")),
            gpui::KeyBinding::new("cmd-d", FerrisViewDictate, Some("FerrisQuery")),
        ]);
        Self {
            env,
            focus: cx.focus_handle(),
            store: FerrisStore::new(),
            hits: Vec::new(),
            hits_pending: false,
            search_error: false,
            ask_state: ferris_ask_state(None),
            index_status: None,
            active_entry: 0,
            caret_visible: true,
            now_ms: 0,
            dictation: cx.new(|cx| DictationStrip::new(env, cx)),
            scroll: ScrollHandle::new(),
        }
    }

    pub fn env(&self) -> ComposerEnv {
        self.env
    }
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
    pub fn dictation(&self) -> Entity<DictationStrip> {
        self.dictation.clone()
    }
    pub fn store(&self) -> &FerrisStore {
        &self.store
    }
    pub fn phase(&self) -> FerrisPhase {
        self.store.phase()
    }
    pub fn query(&self) -> &str {
        self.store.query()
    }
    pub fn ask_state(&self) -> FerrisAskState {
        self.ask_state
    }
    /// Selection index over [question row, …hits] (the question row is 0).
    pub fn active_entry(&self) -> usize {
        self.active_entry
    }

    /// Wall clock for timestamps and time labels (host pushes it).
    pub fn set_now_ms(&mut self, now_ms: i64, cx: &mut Context<Self>) {
        self.now_ms = now_ms;
        cx.notify();
    }

    fn now(&self) -> chrono::DateTime<chrono::Local> {
        use chrono::TimeZone;
        chrono::Local
            .timestamp_millis_opt(self.now_ms)
            .single()
            .unwrap_or_else(chrono::Local::now)
    }

    fn row_time(&self, ts_ms: Option<i64>) -> String {
        i18n::format_row_time(self.env.language, ts_ms, self.now())
    }

    /// Replaces the query text (host IME wiring calls this).
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.store.set_query(query);
        self.active_entry = 0;
        cx.notify();
    }

    /// Appends dictated/typed text (port of the dictation `onText`).
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let current = self.store.query().trim_end().to_owned();
        let next = if current.is_empty() {
            text.to_owned()
        } else {
            format!("{current} {text}")
        };
        self.set_query(&next, cx);
    }

    /// Live local hits for the current query (debounced search result).
    pub fn set_hits(
        &mut self,
        hits: Vec<SemanticHit>,
        pending: bool,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        self.hits = hits;
        self.hits_pending = pending;
        self.search_error = error;
        cx.notify();
    }

    pub fn set_ask_readiness(&mut self, status: Option<FerrisReadiness>, cx: &mut Context<Self>) {
        self.ask_state = ferris_ask_state(status);
        cx.notify();
    }

    pub fn set_index_status(&mut self, status: Option<FerrisIndexStatus>, cx: &mut Context<Self>) {
        self.index_status = status;
        cx.notify();
    }

    /// Toggles the streaming caret (the host drives the blink timer).
    pub fn tick_caret(&mut self, cx: &mut Context<Self>) {
        self.caret_visible = !self.caret_visible;
        cx.notify();
    }

    /// The visible hits: at most 8, only while typing a searchable query.
    fn visible_hits(&self) -> &[SemanticHit] {
        let searchable =
            self.phase() == FerrisPhase::Typing && self.store.query().trim().chars().count() >= 2;
        if searchable {
            &self.hits[..self.hits.len().min(MAX_VISIBLE_HITS)]
        } else {
            &[]
        }
    }

    /// Asks the question in the field. The host evaluates the provider
    /// readiness fresh at ask time (the pushed `ask_state` only drives the
    /// row's display): a blocked ferris opens Settings → Ferris there, and the
    /// question returns to the field via `cancel_ask`.
    pub fn ask(&mut self, cx: &mut Context<Self>) {
        let question: String = self
            .store
            .query()
            .trim()
            .chars()
            .take(MAX_QUERY_CHARS)
            .collect();
        let hits = self.visible_hits().to_vec();
        let now_ms = self.now_ms;
        if let Some(history) = self.store.begin_ask(&question, hits, now_ms) {
            self.active_entry = 0;
            self.scroll.set_offset(Default::default());
            cx.emit(FerrisViewEvent::Ask { question, history });
            cx.notify();
        }
    }

    /// Applies a streaming ai:chatChunk push.
    pub fn apply_chunk(
        &mut self,
        chat_id: &str,
        chunk: &str,
        sources: Option<Vec<FerrisSource>>,
        done: bool,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.store.apply_chunk(chat_id, chunk, sources, done, error);
        cx.notify();
    }

    pub fn set_chat_id(&mut self, chat_id: &str, seq: Option<u64>, cx: &mut Context<Self>) {
        self.store.set_chat_id(chat_id, seq);
        cx.notify();
    }

    pub fn fail_ask(&mut self, message: &str, seq: Option<u64>, cx: &mut Context<Self>) {
        self.store.fail_ask(message, seq);
        cx.notify();
    }

    /// Cancel button: aborts the stream; the question returns to the field.
    pub fn cancel_ask(&mut self, cx: &mut Context<Self>) {
        if !self.store.asking() {
            return;
        }
        self.store.cancel_ask();
        cx.emit(FerrisViewEvent::CancelAsk);
        cx.notify();
    }

    /// n / NEW QUESTION: back to the empty state.
    pub fn new_question(&mut self, cx: &mut Context<Self>) {
        self.store.new_question();
        self.active_entry = 0;
        cx.notify();
    }

    /// Loads a persisted conversation into the sheet.
    pub fn open_conversation(
        &mut self,
        id: i64,
        messages: Vec<FerrisMessage>,
        cx: &mut Context<Self>,
    ) {
        self.store.open_conversation(id, messages);
        self.active_entry = 0;
        cx.notify();
    }

    /// After ferris:save: adopt the persisted conversation id.
    pub fn set_saved(&mut self, id: i64, cx: &mut Context<Self>) {
        self.store.set_saved(id);
        cx.notify();
    }

    /// `[n]` citation click on the newest answer: jump to the cited thread.
    pub fn jump_to_citation(&mut self, n: u32, cx: &mut Context<Self>) {
        let sources = self
            .store
            .messages()
            .iter()
            .rev()
            .find(|m| m.role == FerrisRole::Assistant)
            .map(|m| m.sources.clone());
        if let Some(sources) = sources {
            self.jump_to_source(&sources, n, cx);
        }
    }

    /// Citation/source click target mapping: index → cited thread/message.
    fn jump_to_source(&mut self, sources: &[FerrisSource], n: u32, cx: &mut Context<Self>) {
        if let Some(source) = sources.iter().find(|s| s.index == n) {
            cx.emit(FerrisViewEvent::JumpToThread {
                thread_key: source.thread_key.clone(),
                mailbox: source.mailbox,
            });
        }
    }

    fn entry_count(&self) -> usize {
        1 + self.visible_hits().len()
    }

    pub fn move_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let count = self.entry_count();
        let current = self.active_entry.min(count.saturating_sub(1));
        let next = (current as i32 + delta).clamp(0, count as i32 - 1);
        self.active_entry = next.max(0) as usize;
        cx.notify();
    }

    /// ↵: opens the active hit, or asks when the question row is active.
    pub fn run_active(&mut self, cx: &mut Context<Self>) {
        if self.phase() == FerrisPhase::Typing
            && self.active_entry > 0
            && let Some(hit) = self.visible_hits().get(self.active_entry - 1)
        {
            cx.emit(FerrisViewEvent::JumpToThread {
                thread_key: hit.thread_key.clone(),
                mailbox: Some(hit.mailbox),
            });
            return;
        }
        self.ask(cx);
    }

    /// Opens hit row `index` directly (click).
    pub fn open_hit(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(hit) = self.visible_hits().get(index) {
            cx.emit(FerrisViewEvent::JumpToThread {
                thread_key: hit.thread_key.clone(),
                mailbox: Some(hit.mailbox),
            });
        }
    }

    /// A suggestion chip: fills the field and asks — the host decides whether
    /// Ferris is ready (a blocked ferris opens Settings instead).
    pub fn choose_suggestion(&mut self, key: StringKey, cx: &mut Context<Self>) {
        let text = self.env.t(key);
        self.set_query(text, cx);
        self.ask(cx);
    }

    /// Esc cascade, step 1: only clear the field.
    pub fn clear_query(&mut self, cx: &mut Context<Self>) {
        if !self.store.query().is_empty() {
            self.set_query("", cx);
        }
    }

    fn mailbox_label(&self, mailbox: Mailbox) -> &'static str {
        self.env.t(mailbox.label_key())
    }
}
