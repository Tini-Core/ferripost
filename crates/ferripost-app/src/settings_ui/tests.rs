//! The settings window as a whole: its pages, the search and the keys.

use super::*;
use crate::theme::{Mode, Theme};

#[gpui::test]
fn calendar_sign_in_is_opt_in_and_clears_on_navigation(cx: &mut gpui::TestAppContext) {
    let (settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
    cx.simulate_resize(gpui::size(px(1350.), px(820.)));
    settings.update(cx, |v, cx| v.set_page(SettingsPageId::Calendar, cx));
    cx.run_until_parked();
    settings.read_with(cx, |v, _| assert!(v.caldav.is_none()));
    let button = cx.debug_bounds("calendar-add").expect("add calendar");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    settings.read_with(cx, |v, _| assert!(v.caldav.is_some()));
    settings.update(cx, |v, cx| v.set_page(SettingsPageId::General, cx));
    settings.read_with(cx, |v, _| assert!(v.caldav.is_none()));
}

#[gpui::test]
fn settings_view_renders_all_seven_pages(cx: &mut gpui::TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        for expert in [false, true] {
            let (view, cx) = cx.add_window_view(|_, cx| {
                let mut view = SettingsView::new(cx);
                view.state.theme = theme;
                view.state.expert = expert;
                view
            });
            cx.simulate_resize(gpui::size(px(1440.), px(900.)));
            for page in SettingsPageId::ALL {
                view.update(cx, |view, cx| {
                    view.page = page;
                    view.search.clear();
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(
                    cx.debug_bounds("settings-view").is_some(),
                    "settings view must render {theme:?} expert={expert} page={page:?}"
                );
                assert!(
                    cx.debug_bounds("settings-nav").is_some(),
                    "nav must render {theme:?} expert={expert} page={page:?}"
                );
                assert!(
                    cx.debug_bounds("settings-main").is_some(),
                    "content must render {theme:?} expert={expert} page={page:?}"
                );
            }
        }
    }
}

#[gpui::test]
fn theme_picker_renders_all_five_miniatures(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-view").is_some());
    assert_eq!(Theme::ALL.len(), 5);
    let mode_row = cx.debug_bounds("setting-mode").expect("mode row");
    let first = cx
        .debug_bounds("theme-swatch-Ferripost")
        .expect("first theme preview");
    for theme in [
        "theme-swatch-Ferripost",
        "theme-swatch-Paper",
        "theme-swatch-Nord",
        "theme-swatch-Catppuccin",
        "theme-swatch-Contrast",
    ] {
        let swatch = cx.debug_bounds(theme).expect("theme preview");
        assert_eq!(
            swatch.top(),
            first.top(),
            "five previews fit on a single row at full width"
        );
        assert!(
            swatch.bottom() <= mode_row.top(),
            "swatch {theme:?} must stay above the mode row"
        );
    }
    for theme in Theme::ALL {
        for mode in [Mode::Light, Mode::Dark] {
            let palette = theme.palette(mode);
            // A miniature needs at least one contrasting pair of roles
            // to be visible; Contrast Light intentionally has app ==
            // content == white, so check text vs content instead.
            assert_ne!(
                palette.text, palette.content,
                "{theme:?} {mode:?} miniature needs text/content contrast"
            );
        }
    }
    // Switch to each theme via the state and confirm no panic.
    for theme in Theme::ALL {
        view.update(cx, |view, cx| {
            view.state.theme = theme;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-view").is_some());
    }
}

#[gpui::test]
fn search_filters_results_without_panics(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();
    // Type a query that matches across pages.
    view.update(cx, |view, cx| {
        view.search = "theme".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-view").is_some());
    // Clear the query: back to the page view.
    view.update(cx, |view, cx| {
        view.search.clear();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-view").is_some());
    // A query with no results renders the empty note.
    view.update(cx, |view, cx| {
        view.search = "zzzznope".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-view").is_some());
    view.update(cx, |view, cx| {
        view.search.clear();
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn expert_mode_toggle_shows_banner(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.state.expert = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("settings-expert-banner").is_some(),
        "expert banner must render when expert mode is on"
    );
    view.update(cx, |view, cx| {
        view.state.expert = false;
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn deep_link_focus_flashes_row(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();
    // Simulate a search jump: set the focused setting and its page.
    view.update(cx, |view, cx| {
        view.page = SettingsPageId::General;
        view.state.focused_setting = "theme".to_owned();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("setting-theme").is_some(),
        "focused row must carry the setting-theme debug selector"
    );
}

#[gpui::test]
fn openrouter_api_key_field_receives_keystrokes_when_focused(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(cx);
        // Switch to Ferris page in cloud mode so the key field renders.
        view.page = SettingsPageId::Ferris;
        view.state.ferris_mode = FerrisMode::Cloud;
        view.task_models.draft_profile = "openrouter".to_owned();
        view.state.openrouter_editing = true;
        window.focus(&view.api_key_focus, cx);
        view.settings_focus = SettingsFocus::OpenRouterApiKey;
        view
    });
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("or-key-field").is_some(),
        "key field renders"
    );

    // Type a synthetic key via real keystrokes.
    cx.simulate_keystrokes("s k - o r - v 1 - t e s t - k e y - 1 2 3 4 5");
    view.read_with(cx, |v, _| {
        assert!(
            v.api_key.content().starts_with("sk-or-v1-test-key"),
            "input received keystrokes"
        );
        // The field stays masked: display shows bullets, not the key.
        let display = v.api_key.display();
        assert!(!display.contains("sk-or"), "display must stay masked");
        // Debug must not leak the key.
        let debug = format!("{:?}", v.api_key);
        assert!(!debug.contains("sk-or"), "Debug must redact the key");
    });

    // Backspace removes the last character.
    cx.simulate_keystrokes("backspace backspace backspace backspace backspace");
    view.read_with(cx, |v, _| {
        assert!(
            !v.api_key.content().ends_with("12345"),
            "backspace removed trailing chars"
        );
    });

    // Escape clears the field.
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| {
        assert!(v.api_key.is_empty(), "Escape clears the key field");
    });
}

#[gpui::test]
fn jk_page_navigation_steps_through_the_seven_pages(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|window, cx| {
        let view = SettingsView::new(cx);
        window.focus(&view.focus_handle(), cx);
        view
    });
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::General);

    // j/k step through the 7 pages, clamped at both ends.
    cx.simulate_keystrokes("j");
    assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::Accounts);
    cx.simulate_keystrokes("j j j j j j");
    assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::Help);
    cx.simulate_keystrokes("j");
    assert_eq!(
        view.read_with(cx, |v, _| v.page),
        SettingsPageId::Help,
        "clamped at the last page"
    );
    cx.simulate_keystrokes("k");
    assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::Privacy);
    cx.simulate_keystrokes("k k k k k k k");
    assert_eq!(
        view.read_with(cx, |v, _| v.page),
        SettingsPageId::General,
        "clamped at the first page"
    );
}

#[gpui::test]
fn escape_clears_the_search_field_before_cascading(cx: &mut gpui::TestAppContext) {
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
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(cx);
        view.focus_search(window, cx);
        view
    });
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    cx.run_until_parked();

    // While the search field holds focus, j types instead of navigating.
    cx.simulate_keystrokes("j");
    assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::General);
    assert_eq!(view.read_with(cx, |v, _| v.search.clone()), "j");

    // Esc with a non-empty field clears it and keeps the keystroke.
    cx.simulate_keystrokes("escape");
    assert_eq!(view.read_with(cx, |v, _| v.search.clone()), "");
    assert_eq!(
        *escapes.borrow(),
        0,
        "Esc must not reach the shell cascade while the field clears"
    );
    // Esc with an empty field propagates (the shell leaves Settings).
    cx.simulate_keystrokes("escape");
    assert_eq!(*escapes.borrow(), 1, "empty-field Esc propagates");
}

/// Cross-check: every entry in SETTINGS_INDEX must have a rendered row
/// on its page. An orphaned index entry (or a missing row) fails the test.
#[gpui::test]
fn settings_index_matches_rendered_rows(cx: &mut gpui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_window, cx| {
        let mut view = SettingsView::new(cx);
        view.state.expert = true;
        view.state.accounts.push(AccountEntry {
            id: 1,
            name: "Test".into(),
            email: "fixture@example.invalid".into(),
            color: 0x123456,
            sync_state: SyncState::Synced,
            error: None,
            message_count: 2,
            signature: String::new(),
            sync_days: None,
            oauth: false,
            sender_name: String::new(),
            senders: Vec::new(),
            login: None,
            shared_offer: super::SharedOffer::Search,
            opens: Vec::new(),
            away: super::AwayOffer::Server,
            away_days: None,
        });
        view.state.block_images = true;
        view.state.verified_only = true;
        view.state.app_lock = true;
        view.state.followups = true;
        view.state.ferris_mode = FerrisMode::Cloud;
        view.task_models.draft_profile = "openrouter".to_owned();
        view.state.openrouter_editing = true;
        view.state.tasks_auto = true;
        view.state.draft_calendar = true;
        view.calendar_accounts.push((1, "Work".into()));
        view.vtodo_calendars.push(VtodoCalendarChoice {
            id: 1,
            label: "Tasks".into(),
        });
        view.own_pgp_keys.push(OwnPgpKeyView {
            fingerprint: "0123456789ABCDEF".into(),
            account_id: Some(1),
            backed_up: false,
            expires: None,
            expired: false,
            has_pq: false,
            imported: true,
        });
        view
    });
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));

    let mut missing: Vec<String> = Vec::new();
    for page in SettingsPageId::ALL {
        view.update(cx, |v, cx| {
            v.page = page;
            v.search.clear();
            cx.notify();
        });
        cx.run_until_parked();
        let expected: Vec<&str> = search::SETTINGS_INDEX
            .iter()
            .filter(|e| e.page == page)
            .map(|e| e.id)
            .collect();
        assert!(!expected.is_empty(), "page {page:?} has indexed rows");
        for id in &expected {
            let selector: &'static str = Box::leak(format!("setting-{id}").into_boxed_str());
            if cx.debug_bounds(selector).is_none() {
                missing.push(format!("{id} (page {page:?})"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "SETTINGS_INDEX entries with no rendered row: {:?}",
        missing
    );
}
