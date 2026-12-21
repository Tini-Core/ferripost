//! Headless tests for [`super::ferris_view`] (kept in a sibling module so the
//! view file stays well under the crate's 800-line limit).

use std::cell::RefCell;
use std::rc::Rc;

use ferripost_core::Language;
use ferripost_core::i18n::StringKey;
use gpui::{TestAppContext, VisualTestContext};

use super::ferris_state::{
    DraftBlock, FerrisMessage, FerrisPhase, FerrisReadiness, FerrisRole, FerrisSource, Mailbox,
    SemanticHit,
};
use super::ferris_view::{FerrisView, FerrisViewDictate, FerrisViewEvent};
use crate::composer::ComposerEnv;
use crate::theme::{Mode, Theme};

fn hit(message_id: i64, thread_key: &str) -> SemanticHit {
    SemanticHit {
        message_id,
        thread_key: thread_key.to_owned(),
        subject: format!("Subject {thread_key}"),
        from_name: Some("Lena".to_owned()),
        from_addr: Some("lena@example.com".to_owned()),
        account_name: "Privat".to_owned(),
        mailbox: Mailbox::Inbox,
        date_ms: 1_000,
        excerpt: "Excerpt".to_owned(),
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

fn collect_events(
    view: &gpui::Entity<FerrisView>,
    cx: &mut VisualTestContext,
) -> (Rc<RefCell<Vec<FerrisViewEvent>>>, gpui::Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let subscription = view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &FerrisViewEvent, _| {
            captured.borrow_mut().push(event.clone());
        })
    });
    (events, subscription)
}

#[gpui::test]
fn ferris_view_state_machine_and_rendering_in_both_themes(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        let env = ComposerEnv::new(theme, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = FerrisView::new(env, cx);
            window.focus(&view.focus_handle());
            view
        });
        let (events, _subscription) = collect_events(&view, cx);
        view.update(cx, |v, cx| v.set_now_ms(1_700_000_000_000, cx));
        cx.run_until_parked();

        // Empty: mascot + suggestion chips.
        assert_eq!(view.read_with(cx, |v, _| v.phase()), FerrisPhase::Empty);
        for selector in [
            "ferris-view",
            "ferris-empty",
            "ferris-mascot",
            "ferris-suggestions",
            "ferris-footer",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
        }

        // Typing: the ask row and live local hits appear.
        view.update(cx, |v, cx| {
            v.set_query("invoice", cx);
            v.set_hits(vec![hit(1, "t1"), hit(2, "t2")], false, false, cx);
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.phase()), FerrisPhase::Typing);
        assert!(cx.debug_bounds("ferris-ask-row").is_some());
        assert!(cx.debug_bounds("ferris-hit-0").is_some());
        assert!(cx.debug_bounds("ferris-hit-1").is_some());

        // ↑↓ selection runs over [question row, …hits]; ↵ on a hit jumps.
        view.update(cx, |v, cx| {
            v.move_selection(1, cx);
            assert_eq!(v.active_entry(), 1);
            v.run_active(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            events.borrow().as_slice(),
            [FerrisViewEvent::JumpToThread {
                thread_key: "t1".to_owned(),
                mailbox: Some(Mailbox::Inbox),
            }]
        );
        view.update(cx, |v, cx| {
            v.move_selection(-1, cx);
            assert_eq!(v.active_entry(), 0);
        });

        // Asking: ↵ on the question row emits Ask and streams the answer.
        view.update(cx, |v, cx| v.ask(cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.phase()), FerrisPhase::Asking);
        {
            let captured = events.borrow();
            let Some(FerrisViewEvent::Ask { question, history }) = captured.last() else {
                panic!("expected Ask");
            };
            assert_eq!(question, "invoice");
            assert!(history.is_empty());
        }
        assert!(cx.debug_bounds("ferris-conversation").is_some());
        assert!(cx.debug_bounds("ferris-caret").is_some());
        assert!(cx.debug_bounds("ferris-cancel").is_some());

        // Streaming chunks append; the done chunk finishes the answer.
        view.update(cx, |v, cx| {
            v.set_chat_id("chat-1", None, cx);
            v.apply_chunk("chat-1", "See [1].", None, false, None, cx);
            v.apply_chunk("chat-1", "", Some(vec![source(1, "t1")]), true, None, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.phase(), FerrisPhase::Conversation);
            assert!(!v.store().asking());
            let answer = &v.store().messages()[1];
            assert_eq!(answer.role, FerrisRole::Assistant);
            assert!(!answer.pending);
            assert_eq!(answer.content, "See [1].");
            // The source was enriched from the live hits at question time.
            assert_eq!(answer.sources[0].subject.as_deref(), Some("Subject t1"));
            assert_eq!(answer.sources[0].mailbox, Some(Mailbox::Inbox));
        });
        // The cited source renders in the SOURCES footer.
        assert!(cx.debug_bounds("ferris-sources").is_some());
        assert!(cx.debug_bounds("ferris-source-1").is_some());

        // [n] citation click target mapping: index → cited thread.
        view.update(cx, |v, cx| v.jump_to_citation(1, cx));
        cx.run_until_parked();
        assert_eq!(
            events.borrow().last(),
            Some(&FerrisViewEvent::JumpToThread {
                thread_key: "t1".to_owned(),
                mailbox: Some(Mailbox::Inbox),
            })
        );

        // Follow-up question, then Cancel: the question returns to the field.
        view.update(cx, |v, cx| {
            v.set_query("second question", cx);
            v.ask(cx);
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.phase()), FerrisPhase::Asking);
        view.update(cx, |v, cx| v.cancel_ask(cx));
        cx.run_until_parked();
        assert_eq!(events.borrow().last(), Some(&FerrisViewEvent::CancelAsk));
        view.read_with(cx, |v, _| {
            assert_eq!(v.phase(), FerrisPhase::Typing);
            assert_eq!(v.query(), "second question");
            assert_eq!(v.store().messages().len(), 2);
        });

        // Esc cascade step 1 clears the field; n resets to the empty state.
        view.update(cx, |v, cx| v.clear_query(cx));
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |v, _| v.phase()),
            FerrisPhase::Conversation
        );
        view.update(cx, |v, cx| v.new_question(cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.phase()), FerrisPhase::Empty);
        assert!(cx.debug_bounds("ferris-empty").is_some());
    }
}

#[gpui::test]
fn sleeping_ferris_display_and_suggestions_ask_through_the_host(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::De);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = FerrisView::new(env, cx);
        window.focus(&view.focus_handle());
        view
    });
    let (events, _subscription) = collect_events(&view, cx);
    cx.run_until_parked();

    // The pushed readiness drives the row's display: blocked shows the 💤
    // note on the question row while typing. Asking itself always goes to
    // the host, which evaluates the readiness fresh and opens Settings → Ferris
    // when blocked.
    view.update(cx, |v, cx| {
        v.set_ask_readiness(Some(FerrisReadiness::Blocked(DraftBlock::NoKey)), cx);
        v.set_query("invoice", cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("ferris-ask-note").is_some());
    view.update(cx, |v, cx| v.ask(cx));
    cx.run_until_parked();
    assert!(
        matches!(events.borrow().last(), Some(FerrisViewEvent::Ask { .. })),
        "the view always hands the question to the host"
    );

    // A suggestion chip fills the field and asks through the host as well.
    view.update(cx, |v, cx| {
        v.new_question(cx);
        v.choose_suggestion(StringKey::ChatSuggestion1, cx)
    });
    cx.run_until_parked();
    assert!(matches!(
        events.borrow().last(),
        Some(FerrisViewEvent::Ask { .. })
    ));
    view.read_with(cx, |v, _| {
        assert!(!v.store().messages().is_empty(), "the turn was begun");
    });

    // ⌘D emits the dictation hook.
    cx.dispatch_action(FerrisViewDictate);
    cx.run_until_parked();
    assert_eq!(
        events.borrow().last(),
        Some(&FerrisViewEvent::DictateRequested)
    );
}

#[gpui::test]
fn ask_error_renders_inline_and_fail_restores_the_question(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Paper, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| FerrisView::new(env, cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.set_query("question", cx);
        v.ask(cx);
        v.set_chat_id("c", None, cx);
        v.fail_ask("network down", None, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("ferris-ask-error").is_some());
    view.read_with(cx, |v, _| {
        assert_eq!(v.query(), "question");
        assert_eq!(v.store().ask_error(), Some("network down"));
        assert_eq!(v.phase(), FerrisPhase::Typing);
    });
    // Typing again clears the error (asserted on state: debug selectors are
    // retained across frames by the headless platform).
    view.update(cx, |v, cx| v.set_query("question 2", cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.store().ask_error(), None));
}

#[gpui::test]
fn escape_clears_a_non_empty_query_and_propagates_when_empty(cx: &mut TestAppContext) {
    use std::cell::RefCell;
    use std::rc::Rc;
    // Replicate the app-level escape binding so propagation is observable.
    let escapes = Rc::new(RefCell::new(0usize));
    let counted = escapes.clone();
    cx.update(|cx: &mut gpui::App| {
        cx.bind_keys([gpui::KeyBinding::new(
            "escape",
            crate::keyboard::EscapeCascade,
            None,
        )]);
        cx.on_action(move |_: &crate::keyboard::EscapeCascade, _| {
            *counted.borrow_mut() += 1;
        });
    });
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = FerrisView::new(env, cx);
        window.focus(&view.focus_handle());
        view
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    cx.run_until_parked();

    // Esc with an empty query propagates to the shell cascade.
    cx.simulate_keystrokes("escape");
    assert_eq!(*escapes.borrow(), 1, "empty-query Esc propagates");

    // Type a query, then Esc clears the field and keeps the keystroke.
    cx.simulate_keystrokes("i n v o i c e");
    assert_eq!(view.read_with(cx, |v, _| v.query().to_owned()), "invoice");
    cx.simulate_keystrokes("escape");
    assert_eq!(view.read_with(cx, |v, _| v.query().to_owned()), "");
    assert_eq!(
        *escapes.borrow(),
        1,
        "clearing Esc must not reach the shell cascade"
    );
    // A second Esc (now empty) propagates again.
    cx.simulate_keystrokes("escape");
    assert_eq!(*escapes.borrow(), 2);
}

#[gpui::test]
fn follow_up_turns_render_as_inverted_ferris_turn_you_chips(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        let env = ComposerEnv::new(theme, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = FerrisView::new(env, cx);
            window.focus(&view.focus_handle());
            view
        });
        cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
        // A finished first exchange plus a follow-up question with its answer.
        view.update(cx, |v, cx| {
            v.set_now_ms(1_700_000_000_000, cx);
            v.open_conversation(
                7,
                vec![
                    FerrisMessage {
                        role: FerrisRole::User,
                        content: "First question".to_owned(),
                        at_ms: 1_700_000_000_000,
                        pending: false,
                        sources: Vec::new(),
                    },
                    FerrisMessage {
                        role: FerrisRole::Assistant,
                        content: "First answer".to_owned(),
                        at_ms: 1_700_000_000_000,
                        pending: false,
                        sources: vec![source(1, "t1")],
                    },
                    FerrisMessage {
                        role: FerrisRole::User,
                        content: "Follow-up question".to_owned(),
                        at_ms: 1_700_000_000_000,
                        pending: false,
                        sources: Vec::new(),
                    },
                    FerrisMessage {
                        role: FerrisRole::Assistant,
                        content: "Follow-up answer".to_owned(),
                        at_ms: 1_700_000_000_000,
                        pending: false,
                        sources: Vec::new(),
                    },
                ],
                cx,
            );
        });
        cx.run_until_parked();
        // The follow-up user turn renders as Ferris-turn-you chip...
        assert!(
            cx.debug_bounds("ferris-turn-you").is_some(),
            "follow-up turn chip missing in {theme:?}"
        );
        assert!(cx.debug_bounds("ferris-turn-you-label").is_some());
        assert!(cx.debug_bounds("ferris-turn-you-text").is_some());
        // ...and the answer's SOURCES card renders below it.
        assert!(cx.debug_bounds("ferris-sources").is_some());
        assert!(cx.debug_bounds("ferris-source-1").is_some());
        // The body is vertically scrollable.
        assert!(cx.debug_bounds("ferris-view").is_some());
    }
}
