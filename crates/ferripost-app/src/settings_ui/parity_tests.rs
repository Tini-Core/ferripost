//! Parity tests for Settings & Onboarding controls:
//! exact scroll-to-row on search jump, AppLock repeat-password validation,
//! account controls (rename/color/signature/style/sync range), and onboarding
//! local AI detection, model cycling, apiStyle, collapsible dictation & close.

use std::cell::RefCell;
use std::rc::Rc;

use ferripost_ai::providers::ApiStyle;
use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};
use gpui::{TestAppContext, VisualTestContext, px};

use super::events::{AccountAction, SettingsAction, StyleAction};
use super::rows::SettingsPageId;
use super::search::SETTINGS_INDEX;
use super::{AccountEntry, ConfigureLock, SettingsView, SyncState};
use crate::composer::ComposerEnv;
use crate::theme::{Mode, Theme};
use crate::views::EndpointKind;
use crate::views::onboarding::{AiChoice, ObStep};
use crate::views::onboarding_wizard::{
    AccountProvider, DetectedServerOption, DictationChoice, FormKind, OnboardingAccount,
    OnboardingWizard, SyncProgress,
};

#[gpui::test]
fn a_search_result_brings_its_row_into_view(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut v = SettingsView::new(cx);
        v.state.expert = true;
        v
    });
    cx.simulate_resize(gpui::size(px(1200.), px(640.)));
    cx.run_until_parked();

    // One row near the end of each long page.
    for id in ["expert", "searchModel"] {
        let entry = SETTINGS_INDEX
            .iter()
            .find(|entry| entry.id == id)
            .expect("known setting");
        view.update(cx, |v, cx| v.open_entry(entry, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.page, entry.page);
            assert_eq!(v.state.focused_setting, id);
        });
        let row = match id {
            "expert" => "setting-expert",
            _ => "setting-searchModel",
        };
        let row = cx.debug_bounds(row).expect("the row is painted");
        assert!(
            row.top() >= px(0.) && row.bottom() <= px(640.),
            "{id} is outside of the window: {row:?}"
        );
    }
}

#[gpui::test]
fn app_lock_repeat_password_validation_and_submit(cx: &mut TestAppContext) {
    let emitted: Rc<RefCell<Vec<ConfigureLock>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = emitted.clone();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut v = SettingsView::new(cx);
        v.page = SettingsPageId::Privacy;
        v.state.app_lock_form_open = true;
        v
    });
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &ConfigureLock, _| {
            sink.borrow_mut().push(ev.clone());
        })
        .detach();
    });
    cx.simulate_resize(gpui::size(px(1200.), px(2200.)));
    cx.run_until_parked();

    // 1. Short password (< 6 chars)
    view.update(cx, |v, cx| {
        v.lock_fields[0].set_content("12345");
        v.lock_fields[1].set_content("12345");
        cx.notify();
    });
    cx.run_until_parked();
    click_selector(cx, "app-lock-save");
    let err = view.read_with(cx, |v, _| v.state.app_lock_error.clone());
    assert_eq!(
        err.as_deref(),
        Some(t(Language::En, StringKey::AppLockPasswordShort))
    );
    assert!(emitted.borrow().is_empty());

    // 2. Mismatched repeat password
    view.update(cx, |v, cx| {
        v.lock_fields[0].set_content("secret123");
        v.lock_fields[1].set_content("secret124");
        cx.notify();
    });
    cx.run_until_parked();
    click_selector(cx, "app-lock-save");
    let err = view.read_with(cx, |v, _| v.state.app_lock_error.clone());
    assert_eq!(
        err.as_deref(),
        Some(t(Language::En, StringKey::AppLockPasswordMismatch))
    );
    assert!(emitted.borrow().is_empty());

    // 3. Matching valid password emits ConfigureLock
    view.update(cx, |v, cx| {
        v.lock_fields[0].set_content("secret123");
        v.lock_fields[1].set_content("secret123");
        cx.notify();
    });
    cx.run_until_parked();
    click_selector(cx, "app-lock-save");
    let events = emitted.borrow();
    assert_eq!(events.len(), 1);
    assert!(events[0].enabled);
    assert_eq!(
        events[0].password.as_ref().map(|p| p.as_str()),
        Some("secret123")
    );
}

#[gpui::test]
fn accounts_page_renders_signature_editor_and_style_controls(cx: &mut TestAppContext) {
    let actions: Rc<RefCell<Vec<SettingsAction>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = actions.clone();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut v = SettingsView::new(cx);
        v.page = SettingsPageId::Accounts;
        v.state.expert = true;
        v.state.accounts.push(AccountEntry {
            id: 7,
            name: "Studio".into(),
            email: "studio@example.com".into(),
            color: 0xf5c6aa,
            sync_state: SyncState::Synced,
            error: None,
            message_count: 142,
            signature: "Jane Doe".into(),
            sync_days: Some(90),
            oauth: false,
            sender_name: String::new(),
            senders: Vec::new(),
            login: None,
            shared_offer: super::SharedOffer::Search,
            opens: Vec::new(),
            away: super::AwayOffer::Server,
            away_days: None,
        });
        v.state.toggle_signature_editing(7);
        v
    });
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &SettingsAction, _| {
            sink.borrow_mut().push(ev.clone());
        })
        .detach();
    });
    cx.simulate_resize(gpui::size(px(1200.), px(2200.)));
    cx.run_until_parked();

    assert!(cx.debug_bounds("sig-editor-7").is_some());
    assert!(cx.debug_bounds("sig-preview-7").is_some());
    assert!(cx.debug_bounds("style-learn-7").is_some());
    assert!(cx.debug_bounds("setting-style").is_some());
    assert!(cx.debug_bounds("setting-styleRules").is_some());

    // Clicking style-learn emits SetStyleLearn
    click_selector(cx, "style-learn-7");
    assert!(actions.borrow().iter().any(|a| matches!(
        a,
        SettingsAction::Style(StyleAction::SetLearn {
            account_id: 7,
            enabled: false
        })
    )));
}

#[gpui::test]
fn the_signature_editor_arranges_blocks_and_the_image(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut v = SettingsView::new(cx);
        v.page = SettingsPageId::Accounts;
        v.state.accounts.push(AccountEntry {
            id: 7,
            name: "Jane Doe".into(),
            email: "studio@example.com".into(),
            color: 0xf5c6aa,
            sync_state: SyncState::Synced,
            error: None,
            message_count: 142,
            signature: String::new(),
            sync_days: Some(90),
            oauth: false,
            sender_name: String::new(),
            senders: Vec::new(),
            login: None,
            shared_offer: super::SharedOffer::Search,
            opens: Vec::new(),
            away: super::AwayOffer::Server,
            away_days: None,
        });
        v.state.toggle_signature_editing(7);
        v
    });
    cx.simulate_resize(gpui::size(px(1200.), px(2200.)));
    cx.run_until_parked();
    let picked = Rc::new(RefCell::new(0));
    let sink = Rc::clone(&picked);
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &SettingsAction, _| {
            let pick = |action: &AccountAction| {
                matches!(action, AccountAction::PickSignatureImage { account_id: 7 })
            };
            if matches!(event, SettingsAction::Account(action) if pick(action)) {
                *sink.borrow_mut() += 1;
            }
        })
        .detach();
    });
    let blocks = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| view.signature_configs[&7].blocks.join(" "))
    };

    click_selector(cx, "sig-block-phone-7");
    click_selector(cx, "sig-block-rule-7");
    assert_eq!(blocks(cx), "name phone rule");
    click_selector(cx, "sig-up-2-7");
    assert_eq!(blocks(cx), "name rule phone");
    click_selector(cx, "sig-down-0-7");
    assert_eq!(blocks(cx), "rule name phone");
    // The first can't go further up.
    click_selector(cx, "sig-up-0-7");
    assert_eq!(blocks(cx), "rule name phone");
    click_selector(cx, "sig-remove-0-7");
    click_selector(cx, "sig-block-phone-7");
    assert_eq!(blocks(cx), "name");
    click_selector(cx, "sig-text-name-7");
    cx.simulate_input("!");
    view.read_with(cx, |view, _| {
        assert_eq!(view.signature_configs[&7].value("name"), "Jane Doe!");
    });

    click_selector(cx, "sig-block-img-7");
    click_selector(cx, "signature-image");
    assert_eq!(*picked.borrow(), 1, "the place for the image asks for one");
    click_selector(cx, "sig-shape-Rounded-7");
    click_selector(cx, "sig-position-Bottom-7");
    click_selector(cx, "sig-border-7");
    for _ in 0..6 {
        click_selector(cx, "sig-padding-more-7");
    }
    click_selector(cx, "sig-padding-less-7");
    click_selector(cx, "sig-background-1-7");
    view.read_with(cx, |view, _| {
        let config = &view.signature_configs[&7];
        assert!(config.img);
        assert_eq!(
            config.img_shape,
            ferripost_core::SignatureImageShape::Rounded
        );
        assert_eq!(config.img_pos, ferripost_core::SignatureImagePos::Bottom);
        assert!(!config.img_border);
        assert_eq!(config.img_padding, 12);
        assert_eq!(config.img_background.as_deref(), Some("#F4F1EA"));
    });
}

#[gpui::test]
fn onboarding_local_detection_api_style_dictation_and_close_form(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let seed = vec![OnboardingAccount {
        id: 1,
        name: "Personal".into(),
        email: "me@example.com".into(),
        provider: AccountProvider::Imap,
        sync: SyncProgress::Ready,
        message_count: 12,
    }];
    let (wizard, cx) = cx.add_window_view(|_, cx| OnboardingWizard::new(env, seed, cx));
    cx.simulate_resize(gpui::size(px(1100.), px(900.)));
    cx.run_until_parked();

    // Advance Welcome -> Connect
    wizard.update(cx, |w, cx| w.enter(cx));
    cx.run_until_parked();
    assert_eq!(wizard.read_with(cx, |w, _| w.step()), ObStep::Connect);

    // Opening an unconnected provider form shows close button; clicking it closes the form.
    wizard.update(cx, |w, cx| w.open_form(FormKind::Gmail, cx));
    cx.run_until_parked();
    assert!(wizard.read_with(cx, |w, _| w.has_open_form()));
    assert!(cx.debug_bounds("ob-connect-close").is_some());
    click_selector(cx, "ob-connect-close");
    assert!(
        !wizard.read_with(cx, |w, _| w.has_open_form()),
        "clicking ob-connect-close should close the form"
    );

    // Advance Connect -> Ai
    wizard.update(cx, |w, cx| w.enter(cx));
    cx.run_until_parked();
    assert_eq!(wizard.read_with(cx, |w, _| w.step()), ObStep::Ai);

    // Step 3: Local auto-detection populates models + Ollama DecisionHint
    wizard.update(cx, |w, cx| {
        w.set_ai_choice(AiChoice::Local, cx);
        w.set_detected_local_servers(
            vec![DetectedServerOption {
                label: "Ollama".into(),
                base_url: "http://127.0.0.1:11434/v1".into(),
                models: vec!["qwen2.5:7b".into(), "llama3.1:8b".into()],
                decision_models: vec!["qwen2.5:3b".into()],
            }],
            cx,
        );
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("ob-local-server-0").is_some());
    assert!(cx.debug_bounds("ob-ai-decision").is_some());
    assert_eq!(
        wizard.read_with(cx, |w, _| w.endpoint(EndpointKind::Local).decision.clone()),
        "qwen2.5:3b"
    );

    // Collapsible Dictation toggle expands options
    assert!(cx.debug_bounds("ob-ai-dictation-toggle").is_some());
    click_selector(cx, "ob-ai-dictation-toggle");
    assert!(cx.debug_bounds("ob-ai-dictation").is_some());
    assert_eq!(
        wizard.read_with(cx, |w, _| w.dictation_choice()),
        DictationChoice::Apple
    );

    // Custom cloud exposes apiStyle selector
    wizard.update(cx, |w, cx| {
        w.set_ai_choice(AiChoice::Cloud, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        wizard.read_with(cx, |w, _| w.endpoint(EndpointKind::Custom).style),
        ApiStyle::Chat
    );
}

fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("expected selector `{selector}` to be rendered"));
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}
