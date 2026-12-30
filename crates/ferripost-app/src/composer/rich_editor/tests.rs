use super::spelling::SPELL_DELAY;
use super::*;
use crate::theme::{Mode, Theme};
use ferripost_core::Language;
use gpui::TestAppContext;
use std::collections::HashSet;

struct TestChecker {
    known: HashSet<String>,
}

impl SpellChecker for TestChecker {
    fn check_word(&self, word: &str) -> bool {
        self.known.contains(&word.to_lowercase())
    }

    fn suggest(&self, _word: &str) -> Vec<String> {
        Vec::new()
    }
}

fn checker() -> Arc<dyn SpellChecker> {
    Arc::new(TestChecker {
        known: ["hallo", "welt", "geht"]
            .iter()
            .map(|w| w.to_string())
            .collect(),
    })
}

#[gpui::test]
fn editor_renders_formats_and_squiggles_in_both_themes(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        let env = ComposerEnv::new(theme, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = RichEditorView::with_spellchecker(env, checker(), cx);
            window.focus(&view.focus_handle(), cx);
            view
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("rich-editor").is_some());
        assert!(cx.debug_bounds("editor-body").is_some());

        view.update(cx, |editor, cx| {
            editor.insert_text("Hallo qxz Welt", cx);
            editor.with_document(|doc| doc.select(0..5), cx);
            editor.toggle_bold(cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(SPELL_DELAY);
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_plain_text(), "Hallo qxz Welt");
            assert_eq!(
                editor.document().to_safe_html(),
                "<p><b>Hallo</b> qxz Welt</p>"
            );
            // The unknown word is marked for the squiggle underline.
            assert_eq!(editor.misspelled().len(), 1);
            assert_eq!(editor.misspelled()[0].word, "qxz");
        });

        // ⌘⇧F toggles the formatting bar (simulated keystrokes exercise
        // the keybinding registered by the view, not just the action).
        cx.simulate_keystrokes("cmd-shift-f");
        cx.run_until_parked();
        assert!(cx.debug_bounds("format-bar").is_some());
        assert!(cx.debug_bounds("format-bold").is_some());
        assert!(cx.debug_bounds("format-link").is_some());
        cx.simulate_keystrokes("cmd-shift-f");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert!(!editor.is_format_bar_visible());
        });

        cx.simulate_keystrokes("cmd-z");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_safe_html(), "<p>Hallo qxz Welt</p>");
        });
        cx.simulate_keystrokes("cmd-shift-z");
        cx.run_until_parked();
        view.read_with(cx, |editor, _| {
            assert_eq!(
                editor.document().to_safe_html(),
                "<p><b>Hallo</b> qxz Welt</p>"
            );
        });
    }
}

#[gpui::test]
fn link_popover_enforces_safe_schemes(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| RichEditorView::new(env, cx));
    cx.run_until_parked();
    view.update(cx, |editor, cx| {
        editor.insert_text("Ferripost", cx);
        editor.with_document(|doc| doc.select(0..9), cx);
        editor.open_link_popover(cx);
        editor.set_link_draft("javascript:alert(1)", cx);
        assert!(!editor.apply_link_draft(cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("link-popover").is_some());
    assert!(cx.debug_bounds("link-error").is_some());
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
    });

    view.update(cx, |editor, cx| {
        editor.set_link_draft("https://ferripost.example", cx);
        assert!(editor.apply_link_draft(cx));
    });
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(
            editor.document().to_safe_html(),
            "<p><a href=\"https://ferripost.example\">Ferripost</a></p>"
        );
    });

    // Removing the link restores plain text.
    view.update(cx, |editor, cx| {
        editor.with_document(|doc| doc.select(0..9), cx);
        editor.open_link_popover(cx);
        editor.remove_link(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
    });
}

#[gpui::test]
fn a_link_is_typed_into_the_popover(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| RichEditorView::new(env, cx));
    view.update(cx, |editor, cx| {
        editor.insert_text("Ferripost", cx);
        editor.with_document(|doc| doc.select(0..9), cx);
        editor.open_link_popover(cx);
    });
    cx.run_until_parked();
    cx.simulate_input("httpx");
    cx.simulate_keystrokes("backspace");
    view.read_with(cx, |editor, _| assert_eq!(editor.link_draft(), "http"));
    // Escape closes the popover and leaves the text alone.
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |editor, _| {
        assert!(!editor.is_link_popover_open());
        assert_eq!(editor.document().to_safe_html(), "<p>Ferripost</p>");
    });

    view.update(cx, |editor, cx| editor.open_link_popover(cx));
    cx.run_until_parked();
    cx.simulate_input("https://ferripost.example");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |editor, _| {
        assert!(!editor.is_link_popover_open());
        assert_eq!(
            editor.document().to_safe_html(),
            "<p><a href=\"https://ferripost.example\">Ferripost</a></p>"
        );
    });
}

#[gpui::test]
fn a_misspelled_word_offers_corrections(cx: &mut TestAppContext) {
    struct Suggests;
    impl SpellChecker for Suggests {
        fn check_word(&self, word: &str) -> bool {
            word != "Wlet"
        }
        fn suggest(&self, _: &str) -> Vec<String> {
            vec!["Welt".into(), "Wert".into()]
        }
    }
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = RichEditorView::with_spellchecker(env, Arc::new(Suggests), cx);
        window.focus(&view.focus_handle(), cx);
        view
    });
    cx.simulate_input("Hallo Wlet");
    cx.executor().advance_clock(SPELL_DELAY);
    cx.run_until_parked();
    let shown = |cx: &gpui::VisualTestContext| {
        view.read_with(cx, |editor, _| editor.shown_marks(true).count())
    };
    // Nobody is told about a word that is still being typed.
    assert_eq!(shown(cx), 0);
    cx.simulate_input(" ok");
    cx.executor().advance_clock(SPELL_DELAY);
    cx.run_until_parked();
    assert_eq!(shown(cx), 1);

    let word = view.read_with(cx, |editor, _| editor.core.boxes(&(6..10))[0]);
    cx.simulate_mouse_move(word.center(), None, gpui::Modifiers::default());
    cx.run_until_parked();
    let first = cx.debug_bounds("spell-suggestion-0").expect("a correction");
    cx.simulate_click(first.center(), gpui::Modifiers::default());
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().to_plain_text(), "Hallo Welt ok");
    });
    view.read_with(cx, |editor, _| assert!(editor.spelling.tip.is_none()));
}

#[gpui::test]
fn editor_cursor_selection_and_clipboard(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = RichEditorView::new(env, cx);
        window.focus(&view.focus_handle(), cx);
        view
    });
    cx.run_until_parked();
    view.update(cx, |editor, cx| {
        editor.insert_text("ab\ncd", cx);
    });
    cx.run_until_parked();

    // Shift+Right extends the selection from the cursor.
    view.update(cx, |editor, cx| {
        editor.with_document(|doc| doc.set_cursor(0), cx);
    });
    cx.simulate_keystrokes("shift-right shift-right");
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().selection(), Some(0..2));
        assert_eq!(editor.document().selected_text(), "ab");
    });

    // Cmd+A selects the whole document; Cmd+C copies it.
    cx.simulate_keystrokes("cmd-a");
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().selection(), Some(0..5));
    });
    cx.simulate_keystrokes("cmd-c");
    cx.run_until_parked();

    // Collapse to the start, then Cmd+V pastes the copied text.
    view.update(cx, |editor, cx| {
        editor.with_document(|doc| doc.set_cursor(0), cx);
    });
    cx.simulate_keystrokes("cmd-v");
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().to_plain_text(), "ab\ncdab\ncd");
    });

    // Home/End move within the line; Shift+End extends to line end.
    view.update(cx, |editor, cx| {
        editor.set_document(crate::composer::RichDocument::from_plain_text("ab\ncd"), cx);
        editor.with_document(|doc| doc.set_cursor(3), cx); // start of "cd"
    });
    cx.simulate_keystrokes("shift-end");
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().selected_text(), "cd");
        assert_eq!(editor.document().selection(), Some(3..5));
    });
    // Home collapses to the line start.
    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().cursor(), 3);
        assert_eq!(editor.document().selection(), None);
    });
    // Up from column 1 of "cd" lands on column 1 of "ab".
    view.update(cx, |editor, cx| {
        editor.with_document(|doc| doc.set_cursor(4), cx);
    });
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    view.read_with(cx, |editor, _| {
        assert_eq!(editor.document().cursor(), 1);
    });
}

#[gpui::test]
fn the_format_buttons_stand_side_by_side(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (_, cx) = cx.add_window_view(|_, cx| {
        let mut editor = RichEditorView::new(env, cx);
        editor.toggle_format_bar(cx);
        editor
    });
    cx.run_until_parked();
    let mut end = px(0.);
    for id in [
        "format-bold",
        "format-italic",
        "format-underline",
        "format-size-small",
        "format-size-normal",
        "format-size-large",
        "format-link",
        "format-close",
    ] {
        let button = cx.debug_bounds(id).expect(id);
        // Those for the size share their borders.
        assert!(button.left() >= end - px(1.), "{id}");
        end = button.right();
    }
}
