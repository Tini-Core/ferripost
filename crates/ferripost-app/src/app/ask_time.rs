//! Asks the user for a time in the menu over the window, and goes on with the
//! answer.

use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, Window};

use crate::keyboard::Overlay;
use crate::overlays::TimeMenuEvent;
use crate::shell::Shell;

type Then = Box<dyn FnOnce(&mut Shell, i64, &mut Context<Shell>)>;

/// The question that the open menu asks.
pub(crate) struct TimeQuestion {
    then: Option<Then>,
    /// Whether the menu got the keyboard.
    focused: bool,
    /// What had the keyboard before, such as the text of a mail.
    returns_to: Option<FocusHandle>,
}

impl Shell {
    pub(crate) fn connect_time_menu(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.time_menu.clone(),
            |shell, _, event: &TimeMenuEvent, cx| {
                shell.show_overlay(None, cx);
                let then = shell.time_question.as_mut().and_then(|q| q.then.take());
                if let (TimeMenuEvent::Pick(at), Some(then)) = (event, then) {
                    then(shell, *at, cx);
                }
            },
        )
        .detach();
    }

    /// Opens the menu. `then` gets a time in the future, and is dropped when
    /// the menu is closed without one.
    pub(crate) fn ask_time(
        &mut self,
        title: StringKey,
        note: Option<StringKey>,
        subject: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, i64, &mut Context<Self>) + 'static,
    ) {
        self.time_menu
            .update(cx, |menu, cx| menu.open(title, note, subject, cx));
        self.time_question = Some(TimeQuestion {
            then: Some(Box::new(then)),
            focused: false,
            returns_to: None,
        });
        self.show_overlay(Some(Overlay::TimeMenu), cx);
        cx.notify();
    }

    /// Gives the keyboard to the menu, and back once it is closed. Without
    /// that the next letters of a mail would be shortcuts.
    pub(crate) fn follow_time_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.state.read(cx).overlay == Some(Overlay::TimeMenu);
        if !open {
            if let Some(focus) = self.time_question.take().and_then(|q| q.returns_to) {
                window.focus(&focus);
            }
            return;
        }
        if let Some(question) = self.time_question.as_mut().filter(|q| !q.focused) {
            question.focused = true;
            question.returns_to = window.focused(cx);
            window.focus(&self.time_menu.read(cx).focus_handle());
        }
    }
}
