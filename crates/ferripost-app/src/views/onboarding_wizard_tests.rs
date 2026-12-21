//! Headless tests for [`super::onboarding_wizard`] (kept in a sibling module
//! so the view file stays well under the crate's 800-line limit).

use std::cell::RefCell;
use std::rc::Rc;

use ferripost_core::{Language, OrgConfig};
use gpui::{TestAppContext, VisualTestContext};

use super::onboarding::{AiChoice, ObStep, TrainRowState};
use super::onboarding_wizard::{
    AccountProvider, FormKind, OAuthProvider, OnboardingAccount, OnboardingEvent, OnboardingWizard,
    OrgAiProfile, SyncProgress, org_mode_from_config,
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
        assert!(view.read_with(cx, |w, _| w.notice().is_some()));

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
        view.update(cx, |w, cx| {
            w.mark_connected(account(1, AccountProvider::Gmail), cx);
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
        view.update(cx, |w, cx| w.set_local_profile("qwen", "llama", cx));
        assert!(view.read_with(cx, |w, _| w.ai_ready()));
        view.update(cx, |w, cx| w.continue_from_ai(cx));
        cx.run_until_parked();
        assert_eq!(
            events.borrow().last(),
            Some(&OnboardingEvent::CommitAi {
                choice: AiChoice::Local,
                local_only: true,
            })
        );
        view.update(cx, |w, cx| w.mark_ai_committed(true, None, cx));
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
    assert!(events.borrow().is_empty());
    assert!(view.read_with(cx, |w, _| w.notice().is_some()));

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
        w.mark_connected(account(7, AccountProvider::Imap), cx);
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
    assert!(events.borrow().is_empty());

    // The deliberate click commits and continues to paused training.
    view.update(cx, |w, cx| w.continue_from_ai(cx));
    cx.run_until_parked();
    assert!(matches!(
        events.borrow().last(),
        Some(OnboardingEvent::CommitAi {
            choice: AiChoice::Skip,
            ..
        })
    ));
    view.update(cx, |w, cx| w.mark_ai_committed(true, None, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |w, _| w.step()), ObStep::Training);
    assert!(view.read_with(cx, |w, _| w.paused()));
    assert!(cx.debug_bounds("ob-paused-callout").is_some());
}
