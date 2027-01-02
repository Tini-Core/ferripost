//! Headless tests for [`super::app_lock_gate`] (kept in a sibling module so
//! the view file stays well under the crate's 800-line limit).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ferripost_core::{AppError, Language};
use gpui::{App, TestAppContext, VisualTestContext, div, prelude::*};

use super::app_lock_gate::{AppLockEvent, AppLockGate, UnlockFailure};
use crate::composer::ComposerEnv;
use crate::theme::{Mode, Theme};

/// A probe workspace view: counts constructions and drops so the tests can
/// prove the gate really unmounts the child (not just covers it).
struct ProbeChild {
    drops: Rc<Cell<usize>>,
}

impl Drop for ProbeChild {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

impl gpui::Render for ProbeChild {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        div()
            .debug_selector(|| "workspace-child".into())
            .child("workspace")
    }
}

struct Counters {
    constructions: Rc<Cell<usize>>,
    drops: Rc<Cell<usize>>,
}

fn collect(
    view: &gpui::Entity<AppLockGate<ProbeChild>>,
    cx: &mut VisualTestContext,
) -> (Rc<RefCell<Vec<AppLockEvent>>>, gpui::Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let subscription = view.update(cx, |_, cx| {
        cx.subscribe_self(move |_, event: &AppLockEvent, _| {
            captured.borrow_mut().push(event.clone());
        })
    });
    (events, subscription)
}

fn gate(
    cx: &mut TestAppContext,
    env: ComposerEnv,
    locked: bool,
) -> (
    gpui::Entity<AppLockGate<ProbeChild>>,
    &mut VisualTestContext,
    Counters,
) {
    let constructions = Rc::new(Cell::new(0usize));
    let drops = Rc::new(Cell::new(0usize));
    let (view, cx) = cx.add_window_view(|_, cx| {
        let c = constructions.clone();
        let d = drops.clone();
        AppLockGate::new(
            env,
            locked,
            move |app: &mut App| {
                c.set(c.get() + 1);
                let drops = d.clone();
                app.new(|_| ProbeChild { drops })
            },
            cx,
        )
    });
    (
        view,
        cx,
        Counters {
            constructions,
            drops,
        },
    )
}

#[gpui::test]
fn locked_gate_unmounts_the_child_completely(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx, counters) = gate(cx, env, false);
    cx.run_until_parked();
    assert!(!view.read_with(cx, |g, _| g.is_locked()));
    assert!(view.read_with(cx, |g, _| g.child().is_some()));
    assert!(cx.debug_bounds("workspace-child").is_some());
    assert_eq!(counters.constructions.get(), 1);

    // Locking drops the child entity — the workspace is gone from the tree.
    view.update(cx, |g, cx| g.set_locked(true, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |g, _| g.is_locked()));
    assert!(view.read_with(cx, |g, _| g.child().is_none()));
    assert_eq!(counters.drops.get(), 1, "child entity must be dropped");
    assert!(cx.debug_bounds("app-lock").is_some());
    assert!(cx.debug_bounds("app-lock-card").is_some());
    assert!(cx.debug_bounds("app-lock-password").is_some());
    assert!(cx.debug_bounds("app-lock-submit").is_some());
}

#[gpui::test]
fn unlocking_rebuilds_the_child_fresh_and_resets_the_lock_screen(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Paper, Mode::Dark, Language::De);
    let (view, cx, counters) = gate(cx, env, true);
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();
    assert!(view.read_with(cx, |g, _| g.is_locked()));
    assert!(view.read_with(cx, |g, _| g.child().is_none()));
    assert_eq!(counters.constructions.get(), 0);

    // A failed attempt with a password, then a successful unlock.
    view.update(cx, |g, cx| {
        g.set_password("secret", cx);
        g.submit_password(cx);
    });
    cx.run_until_parked();
    assert_eq!(events.borrow().len(), 1);
    assert!(
        matches!(events.borrow().as_slice(), [AppLockEvent::UnlockPassword { password }] if password.as_str() == "secret")
    );
    // The password field was cleared immediately on submit.
    assert!(view.read_with(cx, |g, _| g.lock_state().password_is_empty()));
    view.update(cx, |g, cx| {
        g.unlock_result(Err(UnlockFailure::WrongPassword), cx)
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |g, _| g.lock_state().error
        == Some(UnlockFailure::WrongPassword)));
    assert!(cx.debug_bounds("app-lock-error").is_some());

    view.update(cx, |g, cx| {
        g.set_password("secret", cx);
        g.submit_password(cx);
        g.unlock_result(Ok(()), cx);
    });
    cx.run_until_parked();
    assert!(!view.read_with(cx, |g, _| g.is_locked()));
    // A fresh child was built through the factory (construction #1).
    assert_eq!(counters.constructions.get(), 1);
    assert!(view.read_with(cx, |g, _| g.child().is_some()));
    // The lock screen state was reset.
    view.read_with(cx, |g, _| {
        assert!(g.lock_state().error.is_none());
        assert!(g.lock_state().password_is_empty());
        assert!(!g.lock_state().busy);
    });
}

#[gpui::test]
fn lockout_countdown_is_live_and_persistent(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx, _counters) = gate(cx, env, true);
    cx.run_until_parked();

    view.update(cx, |g, cx| {
        g.unlock_result(
            Err(UnlockFailure::Wait {
                retry_after_secs: 30,
            }),
            cx,
        )
    });
    cx.run_until_parked();
    view.read_with(cx, |g, _| {
        assert_eq!(g.lock_state().retry_after_secs, 30);
        assert_eq!(
            g.lock_state().error,
            Some(UnlockFailure::Wait {
                retry_after_secs: 30
            })
        );
    });
    assert!(cx.debug_bounds("app-lock-error").is_some());
    // The message renders the live countdown value.
    let label = view.read_with(cx, |g, _| {
        g.lock_state()
            .error
            .expect("wait error")
            .label(&g.env(), g.lock_state().retry_after_secs)
    });
    assert!(label.contains("30"), "label was {label}");

    // Ticks decrement; the wait error clears when the countdown elapses.
    view.update(cx, |g, cx| g.tick_countdown(cx));
    view.read_with(cx, |g, _| {
        assert_eq!(g.lock_state().retry_after_secs, 29);
        let label = g
            .lock_state()
            .error
            .expect("wait error")
            .label(&g.env(), g.lock_state().retry_after_secs);
        assert!(label.contains("29"), "label was {label}");
    });
    // Submit is refused during the lockout.
    view.update(cx, |g, cx| {
        g.set_password("secret", cx);
        g.submit_password(cx);
    });
    assert!(view.read_with(cx, |g, _| !g.lock_state().password_is_empty()));
    for _ in 0..29 {
        view.update(cx, |g, cx| g.tick_countdown(cx));
    }
    view.read_with(cx, |g, _| {
        assert_eq!(g.lock_state().retry_after_secs, 0);
        assert_eq!(g.lock_state().error, None);
    });
}

#[gpui::test]
fn touch_id_flow_and_failure_mapping(cx: &mut TestAppContext) {
    // Pure mapping of AppLockManager results to lock-screen messages.
    assert_eq!(
        UnlockFailure::from_password_result(&AppError::PolicyDenied, Some(30_000), false),
        UnlockFailure::Wait {
            retry_after_secs: 30
        }
    );
    assert_eq!(
        UnlockFailure::from_password_result(&AppError::PolicyDenied, None, false),
        UnlockFailure::WrongPassword
    );
    // Enrollment lost: PolicyDenied with the enrollment_lost flag maps to the
    // dedicated variant, not "wrong password".
    assert_eq!(
        UnlockFailure::from_password_result(&AppError::PolicyDenied, None, true),
        UnlockFailure::EnrollmentLost
    );
    assert_eq!(
        UnlockFailure::from_password_result(&AppError::PolicyDenied, Some(30_000), true),
        UnlockFailure::EnrollmentLost
    );
    assert_eq!(
        UnlockFailure::from_password_result(&AppError::Unavailable, None, false),
        UnlockFailure::Unavailable
    );
    assert_eq!(
        UnlockFailure::from_biometric_result(&AppError::Unavailable),
        UnlockFailure::Unavailable
    );
    assert_eq!(
        UnlockFailure::from_biometric_result(&AppError::PolicyDenied),
        UnlockFailure::Failed
    );

    // EnrollmentLost renders distinct bilingual copy from WrongPassword.
    let env_en = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let env_de = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::De);
    let lost_en = UnlockFailure::EnrollmentLost.label(&env_en, 0);
    let lost_de = UnlockFailure::EnrollmentLost.label(&env_de, 0);
    let wrong_en = UnlockFailure::WrongPassword.label(&env_en, 0);
    assert_ne!(
        lost_en, wrong_en,
        "EnrollmentLost must differ from WrongPassword"
    );
    assert!(lost_en.contains("lock configuration"), "EN copy: {lost_en}");
    assert!(
        lost_de.contains("Sperr-Konfiguration"),
        "DE copy: {lost_de}"
    );
    assert_ne!(lost_en, lost_de, "DE and EN copy must differ");

    let env = ComposerEnv::new(Theme::Paper, Mode::Light, Language::En);
    let (view, cx, _counters) = gate(cx, env, true);
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();
    // No Touch ID button without availability.
    view.update(cx, |g, cx| g.request_touch_id(cx));
    assert!(events.borrow().is_empty());

    view.update(cx, |g, cx| g.set_touch_id_available(true, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("app-lock-touchid").is_some());
    view.update(cx, |g, cx| g.request_touch_id(cx));
    cx.run_until_parked();
    assert_eq!(events.borrow().as_slice(), [AppLockEvent::UnlockTouchId]);
    // A "no", also from a prompt that nobody answered: the button stays.
    view.update(cx, |g, cx| {
        let failure = UnlockFailure::from_biometric_result(&AppError::PolicyDenied);
        g.unlock_result(Err(failure), cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("app-lock-touchid").is_some());
    // Biometrics unavailable: the button disappears and the error shows.
    view.update(cx, |g, cx| {
        g.unlock_result(
            Err(UnlockFailure::from_biometric_result(&AppError::Unavailable)),
            cx,
        )
    });
    cx.run_until_parked();
    view.read_with(cx, |g, _| {
        assert!(!g.lock_state().touch_id_available);
        assert_eq!(g.lock_state().error, Some(UnlockFailure::Unavailable));
    });

    // The Debug impl never prints a password.
    let event = AppLockEvent::UnlockPassword {
        password: zeroize::Zeroizing::new("secret".to_owned()),
    };
    assert!(!format!("{event:?}").contains("secret"));
}

#[gpui::test]
fn password_keyboard_input_accumulates_backspace_and_submits(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let constructions = Rc::new(Cell::new(0usize));
    let drops = Rc::new(Cell::new(0usize));
    let (view, cx) = cx.add_window_view(|window, cx| {
        let c = constructions.clone();
        let d = drops.clone();
        let gate = AppLockGate::new(
            env,
            true,
            move |app: &mut App| {
                c.set(c.get() + 1);
                let drops = d.clone();
                app.new(|_| ProbeChild { drops })
            },
            cx,
        );
        window.focus(&gate.password_focus_handle(), cx);
        gate
    });
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();

    // Type "abc" via real keystrokes dispatched to the focused element.
    cx.simulate_keystrokes("a b c");
    view.read_with(cx, |g, _| {
        assert!(!g.lock_state().password_is_empty());
    });

    // Backspace deletes the last character, then "d" and Enter submits.
    cx.simulate_keystrokes("backspace d enter");

    // The submit emitted an UnlockPassword event with the accumulated buffer
    // ("abd" — "c" was removed by Backspace), and the field was cleared.
    assert_eq!(events.borrow().len(), 1, "one submit event");
    assert!(
        matches!(events.borrow().as_slice(), [AppLockEvent::UnlockPassword { password }] if password.as_str() == "abd"),
        "expected password \"abd\", got {:?}",
        events.borrow()
    );
    view.read_with(cx, |g, _| {
        assert!(g.lock_state().password_is_empty(), "cleared on submit");
    });
}

#[gpui::test]
fn escape_clears_the_password_input(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let gate = AppLockGate::new(
            env,
            true,
            move |app: &mut App| {
                app.new(|_| ProbeChild {
                    drops: Rc::new(Cell::new(0)),
                })
            },
            cx,
        );
        window.focus(&gate.password_focus_handle(), cx);
        gate
    });
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();

    // Type some characters, then Escape clears without submitting.
    cx.simulate_keystrokes("x y z");
    view.read_with(cx, |g, _| {
        assert!(!g.lock_state().password_is_empty());
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |g, _| {
        assert!(g.lock_state().password_is_empty(), "Escape clears input");
    });
    assert!(events.borrow().is_empty(), "Escape must not submit");
}

#[gpui::test]
fn relock_focuses_password_and_timer_reenables_input(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Dark, Language::En);
    let (view, cx, _) = gate(cx, env, false);
    view.update(cx, |g, cx| {
        g.set_locked(true, cx);
        g.unlock_result(
            Err(UnlockFailure::Wait {
                retry_after_secs: 1,
            }),
            cx,
        );
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("a");
    assert!(view.read_with(cx, |g, _| g.lock_state().password_is_empty()));
    cx.background_executor
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.simulate_keystrokes("b");
    view.read_with(cx, |g, _| {
        assert_eq!(g.lock_state().error, None);
        assert!(!g.lock_state().password_is_empty());
    });
}

#[gpui::test]
fn cmd_v_pastes_clipboard_text_into_the_password_field(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    cx.update(|cx: &mut App| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("s3cret".to_owned()))
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let gate = AppLockGate::new(
            env,
            true,
            move |app: &mut App| {
                app.new(|_| ProbeChild {
                    drops: Rc::new(Cell::new(0)),
                })
            },
            cx,
        );
        window.focus(&gate.password_focus_handle(), cx);
        gate
    });
    let (events, _subscription) = collect(&view, cx);
    cx.run_until_parked();

    // Type a prefix, then ⌘V appends the clipboard text.
    cx.simulate_keystrokes("a b");
    cx.simulate_keystrokes("cmd-v");
    view.read_with(cx, |g, _| {
        assert!(!g.lock_state().password_is_empty());
    });
    // The pasted buffer submits verbatim ("ab" + "s3cret").
    cx.simulate_keystrokes("enter");
    let events = events.borrow();
    assert_eq!(events.len(), 1, "one submit event");
    match &events[0] {
        AppLockEvent::UnlockPassword { password } => {
            assert_eq!(
                password.as_str(),
                "abs3cret",
                "paste appended the clipboard"
            );
        }
        other => panic!("expected UnlockPassword, got {other:?}"),
    }
}

#[gpui::test]
fn touch_id_asks_once_for_a_new_window_and_never_because_of_the_lock(cx: &mut TestAppContext) {
    let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
    let (view, cx) = cx.add_window_view(|_, cx| {
        AppLockGate::new(
            env,
            true,
            move |app: &mut App| {
                app.new(|_| ProbeChild {
                    drops: Rc::new(Cell::new(0)),
                })
            },
            cx,
        )
    });
    let (events, _subscription) = collect(&view, cx);
    view.update(cx, |g, cx| g.set_touch_id_available(true, cx));
    cx.run_until_parked();

    // A new window asks once...
    view.update(cx, |g, cx| g.auto_touch_id(cx));
    view.update(cx, |g, cx| g.auto_touch_id(cx));
    cx.run_until_parked();
    assert_eq!(
        events.borrow().as_slice(),
        [AppLockEvent::UnlockTouchId],
        "exactly one automatic Touch ID prompt per lock cycle"
    );

    // ...and locking again asks nothing until the user wants to unlock.
    view.update(cx, |g, cx| {
        g.unlock_result(Err(UnlockFailure::Failed), cx);
        g.set_locked(false, cx);
        g.set_locked(true, cx);
    });
    cx.run_until_parked();
    assert_eq!(events.borrow().len(), 1, "locking must not ask");
    let button = cx.debug_bounds("app-lock-touchid").expect("button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    assert_eq!(events.borrow().len(), 2, "the button asks");
}

#[gpui::test]
fn paper_theme_uses_square_corners_and_the_380px_card(cx: &mut TestAppContext) {
    // The theme helpers are the single source of the corner radii.
    assert_eq!(crate::chrome::control_radius(Theme::Paper), 0.);
    assert_eq!(crate::chrome::card_radius(Theme::Paper), 0.);
    assert!(crate::chrome::control_radius(Theme::Ferripost) > 0.);

    for theme in [Theme::Ferripost, Theme::Paper] {
        let env = ComposerEnv::new(theme, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let gate = AppLockGate::new(
                env,
                true,
                move |app: &mut App| {
                    app.new(|_| ProbeChild {
                        drops: Rc::new(Cell::new(0)),
                    })
                },
                cx,
            );
            window.focus(&gate.password_focus_handle(), cx);
            gate
        });
        cx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(900.)));
        cx.run_until_parked();
        let card = cx
            .debug_bounds("app-lock-card")
            .unwrap_or_else(|| panic!("lock card renders in {theme:?}"));
        assert_eq!(
            card.right() - card.left(),
            gpui::px(380.),
            "the lock card is 380px wide in {theme:?}"
        );
        assert!(cx.debug_bounds("app-lock-password").is_some());
        view.update(cx, |g, cx| g.set_locked(false, cx));
        cx.run_until_parked();
    }
}
