//! Asks the user for a time in the menu over the window, and goes on with the
//! answer.

use ferripost_core::i18n::StringKey;
use gpui::{App, Context, FocusHandle, Window};

use crate::keyboard::Overlay;
use crate::overlays::TimeMenuEvent;
use crate::shell::Shell;

type Then = Box<dyn FnOnce(&mut Shell, i64, &mut Context<Shell>)>;

/// The question that the open menu asks.
pub(crate) struct TimeQuestion {
    then: Option<Then>,
    focus: BorrowedFocus,
}

/// The keyboard while a menu has it. Without a way back the next letters of a
/// mail would be shortcuts.
#[derive(Default)]
pub(crate) struct BorrowedFocus {
    taken: bool,
    /// What had the keyboard before, such as the text of a mail.
    returns_to: Option<FocusHandle>,
}

impl BorrowedFocus {
    /// Gives the keyboard to the menu, once.
    pub(crate) fn take(&mut self, menu: &FocusHandle, window: &mut Window, cx: &mut App) {
        if !self.taken {
            self.taken = true;
            self.returns_to = window.focused(cx);
            window.focus(menu, cx);
        }
    }

    pub(crate) fn give_back(self, window: &mut Window, cx: &mut App) {
        if let Some(focus) = self.returns_to {
            window.focus(&focus, cx);
        }
    }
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
            focus: BorrowedFocus::default(),
        });
        self.show_overlay(Some(Overlay::TimeMenu), cx);
        cx.notify();
    }

    /// Gives the keyboard to the menu, and back once it is closed.
    pub(crate) fn follow_time_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).overlay != Some(Overlay::TimeMenu) {
            if let Some(question) = self.time_question.take() {
                question.focus.give_back(window, cx);
            }
        } else if let Some(question) = &mut self.time_question {
            let menu = self.time_menu.read(cx).focus_handle();
            question.focus.take(&menu, window, cx);
        }
    }
}
