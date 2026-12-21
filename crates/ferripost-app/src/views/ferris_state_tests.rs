//! Unit tests for [`super::ferris_state`] (kept in a sibling module so the
//! state file stays well under the crate's 800-line limit).

use ferripost_core::i18n::StringKey;

use super::ferris_state::*;

fn hit(thread_key: &str) -> SemanticHit {
    SemanticHit {
        message_id: 7,
        thread_key: thread_key.to_owned(),
        subject: "Invoice".to_owned(),
        from_name: Some("Lena".to_owned()),
        from_addr: Some("lena@example.com".to_owned()),
        account_name: "Privat".to_owned(),
        mailbox: Mailbox::Inbox,
        date_ms: 1_000,
        excerpt: "…".to_owned(),
        confidence_clear: true,
    }
}

fn source(index: u32, thread_key: &str) -> FerrisSource {
    FerrisSource {
        index,
        thread_key: thread_key.to_owned(),
        subject: None,
        account_name: None,
        mailbox: None,
        date_ms: None,
    }
}

fn user(content: &str) -> FerrisMessage {
    FerrisMessage {
        role: FerrisRole::User,
        content: content.to_owned(),
        at_ms: 1,
        pending: false,
        sources: Vec::new(),
    }
}

fn assistant(content: &str, pending: bool) -> FerrisMessage {
    FerrisMessage {
        role: FerrisRole::Assistant,
        content: content.to_owned(),
        at_ms: 2,
        pending,
        sources: Vec::new(),
    }
}

#[test]
fn phase_derivation_matches_the_design() {
    assert_eq!(ferris_phase("", false, 0), FerrisPhase::Empty);
    assert_eq!(ferris_phase("  ", false, 0), FerrisPhase::Empty);
    assert_eq!(ferris_phase("invoice", false, 0), FerrisPhase::Typing);
    assert_eq!(ferris_phase("", true, 2), FerrisPhase::Asking);
    assert_eq!(ferris_phase("", false, 2), FerrisPhase::Conversation);
    // Asking wins over a non-empty query; typing wins over history.
    assert_eq!(ferris_phase("follow-up", true, 2), FerrisPhase::Asking);
    assert_eq!(ferris_phase("follow-up", false, 2), FerrisPhase::Typing);
}

#[test]
fn ask_state_sleeps_only_when_blocked() {
    let awake = FerrisAskState {
        asleep: false,
        note_key: StringKey::FerrisAskNote,
    };
    assert_eq!(ferris_ask_state(None), awake);
    assert_eq!(ferris_ask_state(Some(FerrisReadiness::Ready)), awake);
    assert_eq!(
        ferris_ask_state(Some(FerrisReadiness::Blocked(DraftBlock::NoKey))),
        FerrisAskState {
            asleep: true,
            note_key: StringKey::FerrisAskDisabled,
        }
    );
    assert_eq!(
        ferris_ask_state(Some(FerrisReadiness::Blocked(DraftBlock::LocalOnly))).note_key,
        StringKey::FerrisAskLocalOnly
    );
    assert_eq!(
        ferris_ask_state(Some(FerrisReadiness::Blocked(DraftBlock::NoModel))).note_key,
        StringKey::FerrisAskNoModel
    );
}

#[test]
fn begin_ask_appends_turns_and_returns_prior_history() {
    let mut store = FerrisStore::new();
    assert_eq!(store.begin_ask("   ", Vec::new(), 1), None);
    store.open_conversation(
        5,
        vec![user("old question"), assistant("old answer", false)],
    );
    let history = store.begin_ask("  new question  ", vec![hit("t1")], 100);
    assert_eq!(
        history,
        Some(vec![
            FerrisHistoryTurn {
                role: FerrisRole::User,
                content: "old question".to_owned(),
            },
            FerrisHistoryTurn {
                role: FerrisRole::Assistant,
                content: "old answer".to_owned(),
            },
        ])
    );
    assert!(store.asking());
    assert_eq!(store.phase(), FerrisPhase::Asking);
    assert_eq!(store.query(), "");
    assert_eq!(store.messages().len(), 4);
    assert!(store.messages()[3].pending);
    assert_eq!(store.context_hits().len(), 1);
    // A second question while asking is refused.
    assert_eq!(store.begin_ask("again", Vec::new(), 101), None);
}

#[test]
fn history_is_capped_and_skips_pending() {
    let messages: Vec<FerrisMessage> = (0..20)
        .map(|i| user(&format!("q{i}")))
        .chain(std::iter::once(assistant("pending", true)))
        .collect();
    let history = history_for_ask(&messages);
    assert_eq!(history.len(), 12);
    assert_eq!(history[0].content, "q8");
    assert_eq!(history[11].content, "q19");
    // Content is sliced to 6000 chars.
    let long = vec![user(&"x".repeat(7000))];
    assert_eq!(history_for_ask(&long)[0].content.chars().count(), 6000);
}

#[test]
fn chunks_apply_only_to_the_matching_chat() {
    let mut store = FerrisStore::new();
    store.begin_ask("question", Vec::new(), 1);
    store.set_chat_id("chat-1", Some(store.ask_seq()));
    // Foreign chat ids are ignored.
    store.apply_chunk("chat-2", "bad", None, false, None);
    assert_eq!(store.messages()[1].content, "");
    store.apply_chunk("chat-1", "Hello", None, false, None);
    store.apply_chunk(
        "chat-1",
        " world [1]",
        Some(vec![source(1, "t1")]),
        true,
        None,
    );
    assert!(!store.asking());
    assert_eq!(store.chat_id(), None);
    let answer = &store.messages()[1];
    assert_eq!(answer.content, "Hello world [1]");
    assert!(!answer.pending);
    // The source was enriched from the context hits… none were given.
    assert_eq!(answer.sources[0].subject, None);
}

#[test]
fn stale_seq_and_foreign_chat_ids_are_ignored() {
    let mut store = FerrisStore::new();
    store.begin_ask("question", Vec::new(), 1);
    let seq = store.ask_seq();
    store.set_chat_id("chat-1", Some(seq + 1));
    assert_eq!(store.chat_id(), None);
    store.set_chat_id("chat-1", Some(seq));
    assert_eq!(store.chat_id(), Some("chat-1"));
    // After the answer completes, late ids are ignored.
    store.apply_chunk("chat-1", "done", None, true, None);
    store.set_chat_id("chat-9", None);
    assert_eq!(store.chat_id(), None);
}

#[test]
fn fail_ask_restores_the_question_and_sets_the_error() {
    let mut store = FerrisStore::new();
    store.begin_ask("my question", Vec::new(), 1);
    store.set_chat_id("c", None);
    store.fail_ask("network down", None);
    assert!(!store.asking());
    assert_eq!(store.messages().len(), 0);
    assert_eq!(store.query(), "my question");
    assert_eq!(store.ask_error(), Some("network down"));
    assert_eq!(store.phase(), FerrisPhase::Typing);
    // A stale seq leaves everything untouched.
    store.begin_ask("second", Vec::new(), 2);
    let seq = store.ask_seq();
    store.fail_ask("late error", Some(seq + 5));
    assert!(store.asking());
    assert_eq!(store.ask_error(), None);
}

#[test]
fn chunk_error_fails_the_ask() {
    let mut store = FerrisStore::new();
    store.begin_ask("q", Vec::new(), 1);
    store.set_chat_id("c", None);
    store.apply_chunk("c", "", None, false, Some("boom"));
    assert!(!store.asking());
    assert_eq!(store.ask_error(), Some("boom"));
    assert_eq!(store.query(), "q");
}

#[test]
fn cancel_ask_vanishes_without_a_trace() {
    let mut store = FerrisStore::new();
    store.open_conversation(3, vec![user("old"), assistant("answer", false)]);
    store.begin_ask("cancel me", Vec::new(), 5);
    store.set_chat_id("c", None);
    store.cancel_ask();
    assert!(!store.asking());
    assert_eq!(store.ask_error(), None);
    assert_eq!(store.query(), "cancel me");
    // History is exactly as before asking.
    assert_eq!(store.messages().len(), 2);
    assert_eq!(store.sel_conversation_id(), Some(3));
}

#[test]
fn new_question_and_open_conversation_reset() {
    let mut store = FerrisStore::new();
    store.begin_ask("q", vec![hit("t")], 1);
    store.new_question();
    assert_eq!(store.phase(), FerrisPhase::Empty);
    assert_eq!(store.sel_conversation_id(), None);
    assert!(store.context_hits().is_empty());
    store.open_conversation(9, vec![user("loaded")]);
    assert_eq!(store.phase(), FerrisPhase::Conversation);
    assert_eq!(store.sel_conversation_id(), Some(9));
    store.set_saved(11);
    assert_eq!(store.sel_conversation_id(), Some(11));
}

#[test]
fn enrich_sources_fills_from_live_hits() {
    let sources = vec![
        source(1, "t1"),
        FerrisSource {
            subject: Some("keep".to_owned()),
            ..source(2, "t2")
        },
        source(3, "unknown"),
    ];
    let enriched = enrich_sources(sources, &[hit("t1"), hit("t2")]);
    assert_eq!(enriched[0].subject.as_deref(), Some("Invoice"));
    assert_eq!(enriched[0].account_name.as_deref(), Some("Privat"));
    assert_eq!(enriched[0].mailbox, Some(Mailbox::Inbox));
    assert_eq!(enriched[1].subject.as_deref(), Some("keep"));
    assert_eq!(enriched[2].account_name, None);
}

#[test]
fn citation_target_maps_index_to_source() {
    let mut message = assistant("See [2] and [1].", false);
    message.sources = vec![source(1, "t1"), source(2, "t2"), source(3, "t3")];
    assert_eq!(
        message.citation_target(2).map(|s| s.thread_key.as_str()),
        Some("t2")
    );
    assert_eq!(message.citation_target(9), None);
    // Shown sources: only the cited ones, the rest counts as also-checked.
    let shown = message.shown_sources();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0].index, 1);
    assert_eq!(shown[1].index, 2);
    // Without citations the whole basket stays visible.
    let mut plain = assistant("free answer", false);
    plain.sources = vec![source(1, "t1"), source(2, "t2")];
    assert_eq!(plain.shown_sources().len(), 2);
    // A pending answer shows no sources yet.
    let mut streaming = assistant("partial [1]", true);
    streaming.sources = vec![source(1, "t1")];
    assert!(streaming.shown_sources().is_empty());
}
