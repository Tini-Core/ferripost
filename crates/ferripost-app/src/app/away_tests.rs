//! The out-of-office reply on the settings page. No server is asked: the tests
//! give its answers.

use std::cell::RefCell;
use std::rc::Rc;

use ferripost_mail::away::{AwayReply, AwayState, Clash};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};

use super::drafts_tests::{Desk, desk};
use crate::settings_ui::rows::SettingsPageId;
use crate::settings_ui::{AccountAction, AwayRequest, SettingsAction, SettingsView};
use crate::shell::{Shell, ShellView};

type Requests = Rc<RefCell<Vec<AwayRequest>>>;

fn start<'a>(
    desk: &Desk,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Shell>,
    Entity<SettingsView>,
    Requests,
    &'a mut VisualTestContext,
) {
    let (shell, cx) = desk.start(cx);
    cx.simulate_resize(size(px(1350.), px(2400.)));
    let view = shell.update(cx, |shell, cx| {
        shell.set_view(ShellView::Settings, cx);
        shell.settings.clone()
    });
    let requests = Requests::default();
    let seen = Rc::clone(&requests);
    view.update(cx, |view, cx| {
        view.page = SettingsPageId::Accounts;
        cx.subscribe(&cx.entity(), move |_, _, action, _| {
            if let SettingsAction::Account(AccountAction::Away { request, .. }) = action {
                seen.borrow_mut().push(request.clone());
            }
        })
        .detach();
        cx.notify();
    });
    cx.run_until_parked();
    (shell, view, requests, cx)
}

fn click(selector: String, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(Box::leak(selector.clone().into_boxed_str()));
    let bounds = bounds.unwrap_or_else(|| panic!("{selector} is not shown"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn off(rules: Option<&str>, clash: Option<Clash>) -> AwayState {
    AwayState {
        reply: None,
        on: false,
        rules: rules.map(str::to_owned),
        clash,
    }
}

fn answer(shell: &Entity<Shell>, desk: &Desk, state: AwayState, cx: &mut VisualTestContext) {
    let account = desk.account;
    shell.update(cx, |shell, cx| shell.away_answered(account, Ok(state), cx));
    cx.run_until_parked();
}

fn days(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |shell, cx| {
        shell.settings.read(cx).state.accounts[0]
            .away_days
            .is_some()
    })
}

#[gpui::test]
fn a_reply_is_turned_on_changed_and_turned_off(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, view, requests, cx) = start(&desk, cx);
    click(format!("away-open-{}", desk.account), cx);
    assert_eq!(requests.take(), [AwayRequest::Read]);
    answer(&shell, &desk, off(Some("sogo"), None), cx);
    assert!(!days(&shell, cx));
    // Opening the form turns nothing on.
    assert!(requests.borrow().is_empty());

    click("away-text".to_owned(), cx);
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Ich bin weg.");
    click("away-on".to_owned(), cx);
    let sent = requests.take();
    let [AwayRequest::TurnOn(reply)] = sent.as_slice() else {
        panic!("{sent:?}");
    };
    assert_eq!(reply.text, "Ich bin weg.");
    let reply: AwayReply = reply.clone();
    let on = AwayState {
        reply: Some(reply.clone()),
        on: true,
        ..off(Some("sogo"), None)
    };
    answer(&shell, &desk, on, cx);
    assert!(days(&shell, cx), "the page knows it without asking");

    click("away-off".to_owned(), cx);
    assert_eq!(requests.take(), [AwayRequest::TurnOff]);
    let after = AwayState {
        reply: Some(reply),
        ..off(Some("sogo"), None)
    };
    answer(&shell, &desk, after, cx);
    assert!(!days(&shell, cx));
    let text = view.read_with(cx, |view, _| view.typed_away().map(|reply| reply.text));
    assert_eq!(text.as_deref(), Some("Ich bin weg."));
}

#[gpui::test]
fn nothing_is_turned_on_beside_another_reply_or_without_days(cx: &mut TestAppContext) {
    let desk = desk();
    let (shell, _, requests, cx) = start(&desk, cx);
    let open = format!("away-open-{}", desk.account);
    click(open, cx);
    answer(&shell, &desk, off(Some("sogo"), Some(Clash::Reply)), cx);
    assert!(cx.debug_bounds("away-clash").is_some());
    assert!(cx.debug_bounds("away-on").is_none());
    requests.take();
    click("away-again".to_owned(), cx);
    assert_eq!(requests.take(), [AwayRequest::Read]);
    answer(&shell, &desk, off(None, None), cx);
    click("away-last".to_owned(), cx);
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("1/1/2020");
    click("away-on".to_owned(), cx);
    assert!(requests.take().is_empty());
    assert!(cx.debug_bounds("away-error").is_some());
}
