//! Headless tests for [`super::onboarding_wizard`] (kept in a sibling module
//! so the view file stays well under the crate's 800-line limit).

use std::cell::RefCell;
use std::rc::Rc;

use ferripost_core::{Language, OrgConfig};
use ferripost_mail::server_lookup::{MailServer, MailServers};
use gpui::{TestAppContext, VisualTestContext};

use super::onboarding::{AiChoice, ObStep, TrainRowState};
use super::onboarding_wizard::{
    AccountProvider, DetectedServerOption, EndpointKind, FormKind, OAuthProvider,
    OnboardingAccount, OnboardingEvent, OnboardingWizard, OrgAiProfile, SyncProgress,
    org_mode_from_config,
};
use crate::composer::ComposerEnv;
use crate::theme::{Mode, Theme};

fn account(id: i64, provider: AccountProvider) -> OnboardingAccount {
    OnboardingAccount {
        id,
        name: format!("Account {id}"),
        email: format!("user{id}@example.com"),
        provider,
        sync: SyncProgress::Ready,
        message_count: 42,
    }
}

fn collect(
    view: &gpui::Entity<OnboardingWizard>,
    cx: &mut VisualTestContext,
) -> (Rc<RefCell<Vec<OnboardingEvent>>>, gpui::Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let subscription = view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &OnboardingEvent, _| {
            captured.borrow_mut().push(event.clone());
        })
    });
    (events, subscription)
}

#[gpui::test]
fn wizard_walks_the_four_steps_in_both_themes(cx: &mut TestAppContext) {
    for theme in [Theme::Ferripost, Theme::Paper] {
        let env = ComposerEnv::new(theme, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| OnboardingWizard::new(env, Vec::new(), cx));
        let (events, _subscription) = collect(&view, cx);
        cx.run_until_parked();

        // Step 1: welcome.
        assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Welcome);
        assert!(cx.debug_bounds("ob-welcome").is_some());
        assert!(cx.debug_bounds("onboarding-card").is_some());
        view.update(cx, |w, cx| w.enter(cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Connect);
        assert!(cx.debug_bounds("ob-connect").is_some());

        // Step 2: Enter without an account only notices.
        view.update(cx, |w, cx| w.enter(cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Connect);
        assert!(matches!(
            events.borrow().as_slice(),
            [OnboardingEvent::Notice(_)]
        ));
        events.borrow_mut().clear();

        // Gmail OAuth flow.
        view.update(cx, |w, cx| {
            w.open_form(FormKind::Gmail, cx);
            w.set_account_name("Privat", cx);
            w.submit_form(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            events.borrow().as_slice(),
            [OnboardingEvent::ConnectOAuth {
                provider: OAuthProvider::Gmail,
                account_name: "Privat".to_owned(),
            }]
        );
        assert_eq!(view.read_with(cx, |w, _| w.busy()), Some(FormKind::Gmail));

        // The reason stays in the form, and trying again clears it.
        assert!(cx.debug_bounds("ob-connect-error").is_none());
        view.update(cx, |w, cx| w.mark_connect_failed("nope", cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("ob-connect-error").is_some());
        assert!(view.read_with(cx, |w, _| w.has_connect_error()));
        view.update(cx, |w, cx| w.submit_form(cx));
        assert!(!view.read_with(cx, |w, _| w.has_connect_error()));
        view.update(cx, |w, cx| {
            w.set_accounts(vec![account(1, AccountProvider::Gmail)], cx);
            w.mark_connected(1, cx);
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |w, _| w.accounts().len()), 1);
        assert_eq!(view.read_with(cx, |w, _| w.busy()), None);

        // Enter advances to the AI step once an account is connected.
        view.update(cx, |w, cx| w.enter(cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Ai);
        assert!(cx.debug_bounds("ob-ai").is_some());

        // Step 3: local option not ready until the profile is set.
        assert!(!view.read_with(cx, |w, _| w.ai_ready()));
        // Entering the step asks for local AI only and looks for servers.
        assert!(events.borrow().ends_with(&[
            OnboardingEvent::LocalOnly(true),
            OnboardingEvent::DetectLocal
        ]));
        view.update(cx, |w, cx| {
            let models = vec!["qwen3:30b".to_owned(), "llama3.2:3b".to_owned()];
            w.set_models(EndpointKind::Local, models, Vec::new(), cx);
        });
        assert!(view.read_with(cx, |w, _| w.ai_ready()));
        view.update(cx, |w, cx| w.continue_from_ai(cx));
        cx.run_until_parked();
        assert_eq!(events.borrow().last(), Some(&OnboardingEvent::CommitAi));
        view.update(cx, |w, cx| w.mark_ai_committed(Ok(()), cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Training);
        assert!(!view.read_with(cx, |w, _| w.paused()));
        assert!(cx.debug_bounds("ob-training").is_some());
        // Training was requested for the connected account.
        assert_eq!(
            events.borrow().last(),
            Some(&OnboardingEvent::TrainRequested { account_id: 1 })
        );

        // Step 4: progress, honest done, then finish.
        view.update(cx, |w, cx| w.set_train_progress(1, 50, cx));
        assert_eq!(
            view.read_with(cx, |w, _| w.row_states()),
            vec![TrainRowState::Running]
        );
        assert!(!view.read_with(cx, |w, _| w.finish_enabled()));
        view.update(cx, |w, cx| w.mark_train_done(1, "formal · de/en", cx));
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |w, _| w.row_states()),
            vec![TrainRowState::Done]
        );
        assert!(view.read_with(cx, |w, _| w.finish_enabled()));
        assert!(cx.debug_bounds("ob-finish").is_some());
        view.update(cx, |w, cx| w.enter(cx));
        cx.run_until_parked();
        assert_eq!(events.borrow().last(), Some(&OnboardingEvent::Finish));
    }
}

#[gpui::test]
fn imap_form_validates_and_defaults_loopback_ports(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::De);
    let (view, cx) = cx.add_window_view(|_, cx| OnboardingWizard::new(env, Vec::new(), cx));
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();
    view.update(cx, |w, cx| {
        w.go_step(ObStep::Connect, cx);
        w.open_form(FormKind::Imap, cx);
        w.set_account_name("Arbeit", cx);
        // Missing address/host/password: refused with a notice.
        w.submit_form(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        events.borrow().as_slice(),
        [OnboardingEvent::Notice(_)]
    ));

    // Valid provider host: 993/587 and imap. → smtp.
    view.update(cx, |w, cx| {
        w.set_addr("user@example.com", cx);
        w.set_host("imap.example.com", cx);
        w.set_pass("secret", cx);
        w.submit_form(cx);
    });
    cx.run_until_parked();
    {
        let captured = events.borrow();
        let Some(OnboardingEvent::ConnectImap(form)) = captured.last() else {
            panic!("expected ConnectImap");
        };
        assert_eq!(form.imap_port, 993);
        assert_eq!(form.smtp_port, 587);
        assert_eq!(form.smtp_host, "smtp.example.com");
        assert_eq!(form.imap_host, "imap.example.com");
        assert_eq!(form.password.as_str(), "secret");
    }

    // Loopback (Proton Bridge): 1143/1025 and the same host for SMTP.
    view.update(cx, |w, cx| {
        w.mark_connect_failed("nope", cx);
        w.set_host("127.0.0.1", cx);
        w.set_port("", cx);
        w.submit_form(cx);
    });
    cx.run_until_parked();
    {
        let captured = events.borrow();
        let Some(OnboardingEvent::ConnectImap(form)) = captured.last() else {
            panic!("expected ConnectImap");
        };
        assert_eq!(form.imap_port, 1143);
        assert_eq!(form.smtp_port, 1025);
        assert_eq!(form.smtp_host, "127.0.0.1");
    }

    // An explicit port wins over the defaults (the host answered the previous
    // attempt, clearing busy).
    view.update(cx, |w, cx| {
        w.mark_connect_failed("nope", cx);
        w.set_host("mail.example.com", cx);
        w.set_port("1143", cx);
        w.submit_form(cx);
    });
    cx.run_until_parked();
    {
        let captured = events.borrow();
        let Some(OnboardingEvent::ConnectImap(form)) = captured.last() else {
            panic!("expected ConnectImap");
        };
        assert_eq!(form.imap_port, 1143);
        assert_eq!(form.smtp_host, "mail.example.com");
    }

    // mark_connected clears the password field (zeroized on replace).
    view.update(cx, |w, cx| {
        w.set_accounts(vec![account(7, AccountProvider::Imap)], cx);
        w.mark_connected(7, cx);
    });
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |w, _| w.accounts().len()), 1);
}

#[gpui::test]
fn org_mode_shows_profiles_and_pauses_honestly(cx: &mut TestAppContext) {
    // The org config flag selects org mode.
    let config = OrgConfig::parse(r#"{"hideOpenRouterOnboarding":true}"#).expect("valid config");
    assert!(org_mode_from_config(&config));
    let plain = OrgConfig::parse(r#"{}"#).expect("valid config");
    assert!(!org_mode_from_config(&plain));

    let env = ComposerEnv::new(Theme::Paper, Mode::Light, Language::En);
    let profiles = vec![
        OrgAiProfile {
            id: "local".to_owned(),
            name: "On-prem".to_owned(),
            base_url: "http://ai.corp.example/v1".to_owned(),
            is_local: true,
            has_key: false,
        },
        OrgAiProfile {
            id: "cloud".to_owned(),
            name: "Corp cloud".to_owned(),
            base_url: "https://ai.corp.example/v1".to_owned(),
            is_local: false,
            has_key: false,
        },
    ];
    let (view, cx) = cx.add_window_view(|_, cx| {
        OnboardingWizard::with_org_profiles(
            env,
            vec![account(1, AccountProvider::Gmail)],
            profiles,
            cx,
        )
    });
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();
    assert!(view.read_with(cx, |w, _| w.org_mode()));

    view.update(cx, |w, cx| w.go_step(ObStep::Ai, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("ob-org-profiles").is_some());
    // The local profile makes the org path ready.
    assert!(view.read_with(cx, |w, _| w.ai_ready()));

    // Org key save for the cloud profile.
    view.update(cx, |w, cx| {
        w.select_org_key_input("cloud", cx);
        w.set_org_key_input("sk-corp", cx);
        w.save_org_key_current(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        events.borrow().last(),
        Some(OnboardingEvent::SaveOrgProfileKey { profile_id, .. }) if profile_id == "cloud"
    ));
    view.update(cx, |w, cx| w.mark_org_key_saved("cloud", true, cx));
    assert!(view.read_with(cx, |w, _| w.org_profiles()[1].has_key));

    // Org continue goes straight to training (no CommitAi event).
    let before = events.borrow().len();
    view.update(cx, |w, cx| w.continue_from_ai(cx));
    cx.run_until_parked();
    assert_eq!(events.borrow().len(), before + 1); // only TrainRequested
    assert!(matches!(
        events.borrow().last(),
        Some(OnboardingEvent::TrainRequested { account_id: 1 })
    ));
    assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Training);
    assert!(!view.read_with(cx, |w, _| w.paused()));

    // Skipping to paused training: rows pause, finish stays enabled.
    view.update(cx, |w, cx| w.skip_to_paused_training(cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |w, _| w.paused()));
    assert_eq!(
        view.read_with(cx, |w, _| w.row_states()),
        vec![TrainRowState::Paused]
    );
    assert!(view.read_with(cx, |w, _| w.finish_enabled()));
    assert!(cx.debug_bounds("ob-paused-callout").is_some());
    view.update(cx, |w, cx| w.back_to_ai(cx));
    assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Ai);
}

#[gpui::test]
fn skip_choice_never_advances_on_enter(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| {
        OnboardingWizard::new(env, vec![account(1, AccountProvider::Gmail)], cx)
    });
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();
    view.update(cx, |w, cx| {
        w.go_step(ObStep::Ai, cx);
        w.set_ai_choice(AiChoice::Skip, cx);
    });
    cx.run_until_parked();
    // Skip is ready, but Enter never chooses it reflexively.
    assert!(view.read_with(cx, |w, _| w.ai_ready()));
    view.update(cx, |w, cx| w.enter(cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Ai);
    assert!(!events.borrow().contains(&OnboardingEvent::CommitAi));

    // The deliberate click commits and continues to paused training.
    view.update(cx, |w, cx| w.continue_from_ai(cx));
    cx.run_until_parked();
    assert!(matches!(
        events.borrow().last(),
        Some(OnboardingEvent::CommitAi)
    ));
    view.update(cx, |w, cx| w.mark_ai_committed(Ok(()), cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Training);
    assert!(view.read_with(cx, |w, _| w.paused()));
    assert!(cx.debug_bounds("ob-paused-callout").is_some());
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let area = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(area.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn the_ai_step_is_filled_in_by_clicks_and_keys(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let accounts = vec![account(1, AccountProvider::Gmail)];
    let (view, cx) = cx.add_window_view(|_, cx| OnboardingWizard::new(env, accounts, cx));
    let (events, _subscription) = collect(&view, cx);
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1600.)));
    view.update(cx, |w, cx| {
        w.go_step(ObStep::Ai, cx);
        let server = DetectedServerOption {
            label: "Ollama".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            models: vec!["qwen3:30b".into(), "llama3.2:3b".into()],
            decision_models: vec!["clef-flash:latest".into()],
        };
        w.set_detected_local_servers(vec![server], cx);
    });
    cx.run_until_parked();

    // The small model sorts, the large one writes.
    let local = |w: &OnboardingWizard| {
        let endpoint = w.endpoint(EndpointKind::Local);
        (endpoint.triage.clone(), endpoint.decision.clone())
    };
    let picked = ("llama3.2:3b".to_owned(), "clef-flash:latest".to_owned());
    assert_eq!(view.read_with(cx, |w, _| local(w)), picked);
    assert!(view.read_with(cx, |w, _| w.ai_ready()));
    click(cx, "ob-model-triage");
    click(cx, "ob-model-triage-0");
    click(cx, "ob-decision");
    click(cx, "ob-decision-0");
    let picked = ("qwen3:30b".to_owned(), String::new());
    assert_eq!(view.read_with(cx, |w, _| local(w)), picked);

    // Another address has to answer first.
    click(cx, "ob-ai-other-address");
    assert!(!view.read_with(cx, |w, _| w.ai_ready()));
    click(cx, "ob-field-LocalUrl");
    cx.simulate_input("http://127.0.0.1:1234/v1");
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        events.borrow().last(),
        Some(OnboardingEvent::TestEndpoint { kind: EndpointKind::Local, url, .. })
            if url == "http://127.0.0.1:1234/v1"
    ));
    view.update(cx, |w, cx| {
        w.set_endpoint_error(EndpointKind::Local, "nothing there", cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("ob-ai-endpoint-error").is_some());

    // The cloud turns "Local only" off, and a bad key never leaves the field.
    click(cx, "ob-ai-option-Cloud");
    assert_eq!(
        events.borrow().last(),
        Some(&OnboardingEvent::LocalOnly(false))
    );
    click(cx, "ob-field-OpenRouterKey");
    cx.simulate_input("nonsense");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(view.read_with(cx, |w, _| w.key_error().is_some()));
    assert_eq!(
        events.borrow().last(),
        Some(&OnboardingEvent::LocalOnly(false))
    );
    click(cx, "ob-local-only");
    assert_eq!(
        events.borrow().last(),
        Some(&OnboardingEvent::LocalOnly(true))
    );
}

fn servers(host: &str, check_domain: Option<&str>) -> MailServers {
    let server = |port| MailServer {
        host: host.to_owned(),
        port,
    };
    MailServers {
        imap: server(143),
        smtp: server(465),
        check_domain: check_domain.map(str::to_owned),
    }
}

#[gpui::test]
fn every_provider_takes_several_accounts(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| OnboardingWizard::new(env, Vec::new(), cx));
    let (events, _subscription) = collect(&view, cx);
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1200.)));
    view.update(cx, |w, cx| w.go_step(ObStep::Connect, cx));
    cx.run_until_parked();

    let mut accounts = Vec::new();
    for id in 1..=2 {
        // The name can be typed right away.
        click(cx, "ob-open-gmail");
        cx.simulate_input(&format!("Mail {id}"));
        click(cx, "ob-connect-submit");
        assert!(matches!(
            events.borrow().last(),
            Some(OnboardingEvent::ConnectOAuth { account_name, .. })
                if *account_name == format!("Mail {id}")
        ));
        // A login that runs keeps its form.
        view.update(cx, |w, cx| w.open_form(FormKind::Imap, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("ob-field-Address").is_none());

        accounts.push(account(id, AccountProvider::Gmail));
        let listed = accounts.clone();
        view.update(cx, |w, cx| {
            w.set_accounts(listed, cx);
            w.mark_connected(id, cx);
        });
        cx.run_until_parked();
        assert!(!view.read_with(cx, |w, _| w.has_open_form()));
    }
    let first = cx.debug_bounds("ob-account-1").expect("first account");
    let second = cx.debug_bounds("ob-account-2").expect("second account");
    assert!(second.top() >= first.bottom());
    // Proton counts as IMAP, and there is room for more of these too.
    accounts.push(account(3, AccountProvider::Proton));
    view.update(cx, |w, cx| w.set_accounts(accounts, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("ob-account-3").is_some());
    click(cx, "ob-open-imap");
    assert!(cx.debug_bounds("ob-field-Address").is_some());
}

#[gpui::test]
fn the_servers_are_filled_in_and_seen_before_the_password_leaves(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| OnboardingWizard::new(env, Vec::new(), cx));
    let (events, _subscription) = collect(&view, cx);
    cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(1200.)));
    view.update(cx, |w, cx| {
        w.go_step(ObStep::Connect, cx);
        w.open_form(FormKind::Imap, cx);
    });
    cx.run_until_parked();

    // Leaving the address with Tab starts the lookup.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    click(cx, "ob-field-AccountName");
    cx.simulate_input("Arbeit");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("lena@example.com");
    assert!(events.borrow().is_empty(), "nobody is asked while typing");
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    let asked = OnboardingEvent::FindServers("lena@example.com".to_owned());
    assert_eq!(events.borrow().as_slice(), std::slice::from_ref(&asked));

    // Connect waits for the servers and sends nothing by itself.
    cx.simulate_input("secret");
    click(cx, "ob-connect-submit");
    view.update(cx, |w, cx| {
        let found = servers("mail.hoster.net", Some("hoster.net"));
        w.servers_found("lena@example.com", Some(found), cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("ob-servers").is_some());
    assert_eq!(events.borrow().as_slice(), [asked]);

    click(cx, "ob-connect-submit");
    {
        let events = events.borrow();
        let Some(OnboardingEvent::ConnectImap(form)) = events.last() else {
            panic!("expected ConnectImap");
        };
        assert_eq!(form.password.as_str(), "secret");
        assert_eq!(
            (form.imap_host.as_str(), form.imap_port),
            ("mail.hoster.net", 143)
        );
        assert_eq!(
            (form.smtp_host.as_str(), form.smtp_port),
            ("mail.hoster.net", 465)
        );
    }

    // Another address replaces what the lookup filled in ...
    view.update(cx, |w, cx| {
        w.mark_connect_failed("nope", cx);
        w.set_addr("lena@example.org", cx);
        w.submit_form(cx);
    });
    cx.run_until_parked();
    let asked = OnboardingEvent::FindServers("lena@example.org".to_owned());
    assert_eq!(events.borrow().last(), Some(&asked));
    // ... but a server that the user typed meanwhile stays.
    view.update(cx, |w, cx| {
        w.set_host("typed.example.org", cx);
        w.servers_found("lena@example.org", Some(servers("a.example.org", None)), cx);
        w.submit_form(cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        events.borrow().last(),
        Some(OnboardingEvent::ConnectImap(form)) if form.imap_host == "typed.example.org"
    ));
}
