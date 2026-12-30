//! Shortcuts of a single key: `j`, `e`, `?` and so on.
//!
//! They are handled here and not as key bindings, because a letter is only a
//! shortcut while nobody types, which a binding cannot know.

use gpui::{Context, KeyDownEvent, Keystroke, Window};
use rusqlite::OptionalExtension;

use ferripost_core::i18n::{self, StringKey, t};

use crate::keyboard::{
    AccountHotkey, MailKeyAction, OpenHelp, OpenOverrideMenu, OpenPalette,
    account_filter_for_hotkey, is_character_key, key_allowed, mail_key_binding,
};
use crate::shell::{Shell, ShellView};

/// The name of a pressed key as the shortcut table writes it: `R` is ⇧R.
/// `None` for keys with a modifier.
fn shortcut_key(stroke: &Keystroke) -> Option<String> {
    let modifiers = stroke.modifiers;
    if modifiers.platform || modifiers.control || modifiers.alt {
        return None;
    }
    let key = match stroke.key.as_str() {
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "enter" => "Enter",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "space" => " ",
        letter if modifiers.shift && is_character_key(letter) => {
            return Some(letter.to_uppercase());
        }
        other => other,
    };
    Some(key.to_owned())
}

impl Shell {
    pub(crate) fn shortcuts_active(&self, cx: &gpui::App) -> bool {
        !self.shows_onboarding()
            && !self.overlay_active(cx)
            && matches!(
                self.view(cx),
                ShellView::Inbox | ShellView::Waiting | ShellView::Tasks | ShellView::Calendar
            )
    }

    /// Runs the shortcut of a pressed key, if there is one.
    pub(crate) fn navigate(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = shortcut_key(&event.keystroke) else {
            return;
        };
        if crate::text_edit::is_typing(window, cx)
            || !self.shortcuts_active(cx)
            || !key_allowed(&key, self.inbox_list.read(cx).single_keys)
        {
            return;
        }
        // A shortcut never also types: `/` opens a field that has the focus.
        cx.stop_propagation();
        let key = key.as_str();
        let view = self.view(cx);
        if view == ShellView::Calendar && self.calendar_key(key, event.is_held, cx) {
            return;
        }
        if view == ShellView::Inbox && self.filter_by_account_key(key, event.is_held, cx) {
            return;
        }
        if view == ShellView::Inbox && self.group_key(key, event, cx) {
            return;
        }
        match key {
            "?" => window.dispatch_action(Box::new(OpenHelp), cx),
            "/" => window.dispatch_action(Box::new(OpenPalette), cx),
            "j" | "ArrowDown" => self.move_in_list(1, cx),
            "k" | "ArrowUp" => self.move_in_list(-1, cx),
            // A new question for Ferris, from anywhere.
            "n" => {
                self.set_view(ShellView::Ferris, cx);
                self.ferris_view.update(cx, |ferris, cx| {
                    ferris.new_question(cx);
                    window.focus(&ferris.focus_handle());
                });
            }
            "i" if view == ShellView::Inbox => {
                window.dispatch_action(Box::new(crate::keyboard::ToggleNeedsYou), cx);
            }
            "d" if view == ShellView::Waiting => {
                let selected = self.waiting_list.read(cx).selected_id.clone();
                if let Some(id) = selected.and_then(|id| id.parse().ok()) {
                    self.stop_waiting_followup(id, cx);
                }
            }
            "o" if view == ShellView::Tasks => self.open_mail_of_task(cx),
            " " if view == ShellView::Tasks && !event.is_held => self.toggle_selected_task(cx),
            _ => self.mail_key(key, event.is_held, window, cx),
        }
    }

    /// The keys that pick several mails.
    fn group_key(&mut self, key: &str, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let shift = event.keystroke.modifiers.shift;
        match key {
            "J" => self.extend_group(1, cx),
            "K" => self.extend_group(-1, cx),
            "ArrowDown" if shift => self.extend_group(1, cx),
            "ArrowUp" if shift => self.extend_group(-1, cx),
            "m" if !event.is_held => self.inbox_list.update(cx, |list, cx| {
                if let Some(open) = list.selected_key.clone() {
                    list.toggle_in_group(&open, cx);
                }
            }),
            "M" if !event.is_held => self.group_senders(cx),
            "m" | "M" => {}
            _ => return false,
        }
        true
    }

    fn extend_group(&mut self, step: isize, cx: &mut Context<Self>) {
        self.inbox_list
            .update(cx, |list, cx| list.extend_group(step, cx));
    }

    fn mail_key(&mut self, key: &str, held: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(binding) = mail_key_binding(key) else {
            return;
        };
        let inbox = self.inbox_list.read(cx);
        if (binding.inbox_view && self.view(cx) != ShellView::Inbox)
            || (binding.inbox_only && !inbox.mbox.holds_inbox_mail())
            || (binding.once && held)
        {
            return;
        }
        if binding.action == MailKeyAction::Undo {
            self.undo_last(cx);
            return;
        }
        let targets = inbox.targets();
        let Some(thread) = inbox.selected_key.clone() else {
            return;
        };
        match binding.action {
            MailKeyAction::File => self.archive_threads(&targets, cx),
            MailKeyAction::Snooze => self.choose_snooze_time(&targets, cx),
            MailKeyAction::Move => self.choose_folder(&targets, cx),
            MailKeyAction::Delete => self.delete_threads(&targets, cx),
            MailKeyAction::ToggleRead => self.toggle_read(&targets, cx),
            MailKeyAction::ToggleFlag => self.toggle_flagged(&targets, cx),
            MailKeyAction::Reply => self.open_inline_reply(crate::composer::ReplyMode::Reply, cx),
            MailKeyAction::ReplyAll => {
                self.open_inline_reply(crate::composer::ReplyMode::ReplyAll, cx);
            }
            MailKeyAction::Forward => self.forward_thread(cx),
            MailKeyAction::Redraft => self.redraft_reply(cx),
            MailKeyAction::Dictate => self.dictate_mail(cx),
            MailKeyAction::Summarize => self.show_summary(&thread, cx),
            MailKeyAction::Override => window.dispatch_action(Box::new(OpenOverrideMenu), cx),
            MailKeyAction::TaskAccept | MailKeyAction::TaskDismiss => {
                let suggested = self.email_sheet.read(cx).suggested_task();
                if suggested.is_some_and(|task| !task.accepted) {
                    let accept = binding.action == MailKeyAction::TaskAccept;
                    self.decide_thread_task_suggestion(accept, cx);
                }
            }
            MailKeyAction::Undo => {}
        }
    }

    /// Shows what Ferris thinks the mail is about.
    pub(super) fn show_summary(&mut self, thread: &str, cx: &mut Context<Self>) {
        let rows = &self.inbox_list.read(cx).rows;
        let row = rows.iter().find(|row| row.thread_key == thread);
        let summary = row.and_then(|row| row.ai_summary.clone());
        let lang = self.state.read(cx).language;
        let text = match summary {
            Some(gist) => i18n::fmt(lang, StringKey::ToastFerrisGist, &[("gist", &gist)]),
            None => t(lang, StringKey::ToastNoQuestion).to_owned(),
        };
        self.push_info_toast(text, chrono::Local::now().timestamp_millis(), cx);
    }

    /// Moves the selection of the visible list by one row.
    fn move_in_list(&mut self, step: isize, cx: &mut Context<Self>) {
        match self.view(cx) {
            ShellView::Inbox => self
                .inbox_list
                .update(cx, |list, cx| list.move_selection(step, cx)),
            ShellView::Waiting => {
                let list = self.waiting_list.read(cx);
                let ids: Vec<&str> = list.rows.iter().map(|r| r.message_id.as_str()).collect();
                let next = neighbor(&ids, &list.selected_id.as_deref(), step).map(str::to_owned);
                if let Some(next) = next {
                    self.open_waiting_item(&next, cx);
                }
            }
            ShellView::Tasks => {
                let list = self.tasks_list.read(cx);
                let ids: Vec<u64> = list.visible_rows().into_iter().map(|r| r.id).collect();
                if let Some(next) = neighbor(&ids, &list.selected_id, step) {
                    self.open_task_item(next as i64, cx);
                }
            }
            _ => {}
        }
    }

    fn toggle_selected_task(&mut self, cx: &mut Context<Self>) {
        let list = self.tasks_list.read(cx);
        let rows = list.visible_rows();
        let task = rows.into_iter().find(|r| Some(r.id) == list.selected_id);
        if let Some((id, done)) = task.map(|task| (task.id, task.done)) {
            self.set_task_done(id as i64, !done, cx);
        }
    }

    fn open_mail_of_task(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.tasks_list.read(cx).selected_id else {
            return;
        };
        let thread = self.services.db().read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT m.thread_key FROM tasks t
                 JOIN messages m ON m.id = t.source_id
                 WHERE t.id = ?1",
                    [id as i64],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        });
        match thread {
            Ok(Some(thread)) => self.jump_to_thread(&thread, cx),
            Ok(None) => self.toast_key(StringKey::ThreadFiled, cx),
            Err(_) => self.read_failed(cx),
        }
    }

    /// 1 to 9 show one account, 0 shows all.
    fn filter_by_account_key(&mut self, key: &str, held: bool, cx: &mut Context<Self>) -> bool {
        let filter = match account_filter_for_hotkey(key, self.accounts.len()) {
            AccountHotkey::All => None,
            AccountHotkey::Account(index) => Some(self.accounts[index].id.unsigned_abs()),
            AccountHotkey::Other => return false,
        };
        if !held && self.inbox_list.read(cx).account_filter.filter != filter {
            self.show_account(filter, cx);
        }
        true
    }

    /// Shows the mail of one account, or of all.
    pub(super) fn show_account(&mut self, filter: Option<u64>, cx: &mut Context<Self>) {
        self.paint_watch.clicked(ferripost_core::Pool::FolderSwitch);
        self.mailbox.folder_id = None;
        self.inbox_list.update(cx, |list, cx| {
            list.account_filter.filter = filter;
            list.show_folders = false;
            list.folder_label = None;
            cx.notify();
        });
        self.load_mailbox(cx);
    }
}

/// The entry `step` places after the current one, without leaving the list.
fn neighbor<T: PartialEq + Copy>(ids: &[T], current: &Option<T>, step: isize) -> Option<T> {
    let last = ids.len().checked_sub(1)?;
    let position = current.and_then(|current| ids.iter().position(|id| *id == current));
    let next = match position {
        Some(position) => position.saturating_add_signed(step).min(last),
        None if step >= 0 => 0,
        None => last,
    };
    Some(ids[next])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::Overlay;

    fn pressed(keys: &str) -> Option<String> {
        shortcut_key(&Keystroke::parse(keys).expect("a key"))
    }

    #[test]
    fn keys_are_named_like_in_the_shortcut_table() {
        assert_eq!(pressed("r").as_deref(), Some("r"));
        assert_eq!(pressed("shift-r").as_deref(), Some("R"));
        assert_eq!(pressed("left").as_deref(), Some("ArrowLeft"));
        assert_eq!(pressed("backspace").as_deref(), Some("Backspace"));
        assert_eq!(pressed("space").as_deref(), Some(" "));
        assert_eq!(pressed("cmd-r"), None);
        for (key, _) in crate::keyboard::MAIL_KEYS {
            let stroke = match *key {
                upper if upper.len() == 1 && upper != upper.to_lowercase() => {
                    format!("shift-{}", upper.to_lowercase())
                }
                other => other.to_lowercase(),
            };
            assert_eq!(pressed(&stroke).as_deref(), Some(*key), "{key}");
        }
    }

    #[test]
    fn the_selection_stays_inside_the_list() {
        assert_eq!(neighbor(&[1, 2, 3], &Some(1), 1), Some(2));
        assert_eq!(neighbor(&[1, 2, 3], &Some(1), -1), Some(1));
        assert_eq!(neighbor(&[1, 2, 3], &Some(3), 1), Some(3));
        assert_eq!(neighbor(&[1, 2, 3], &None, 1), Some(1));
        assert_eq!(neighbor(&[1, 2, 3], &None, -1), Some(3));
        assert_eq!(neighbor::<u64>(&[], &None, 1), None);
    }

    #[gpui::test]
    fn letters_are_shortcuts_until_somebody_types(cx: &mut gpui::TestAppContext) {
        use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
        use crate::composer::Composer as _;
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, _lock, db) = test_services(&dir).expect("services");
        seed_mail(&db).expect("seed");
        cx.update(|cx| cx.bind_keys(crate::app::menus::key_bindings()));
        let (shell, cx) = test_shell(cx, services);
        cx.run_until_parked();
        let state = shell.read_with(cx, |shell, _| shell.state.clone());

        cx.simulate_keystrokes("j r");
        let card = shell.read_with(cx, |shell, cx| shell.email_sheet.read(cx).reply_card());
        let card = card.expect("a reply");
        cx.run_until_parked();
        let editor = card.read_with(cx, |card, _| card.editor());
        let focus = editor.read_with(cx, |editor, _| editor.focus_handle());
        cx.update(|window, _| window.focus(&focus));
        cx.run_until_parked();
        cx.simulate_input("jk/?l#ne1");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.document().to_plain_text(), "jk/?l#ne1");
        });
        state.read_with(cx, |state, _| {
            assert_eq!(state.view, ShellView::Inbox);
            assert_eq!(state.overlay, None);
        });

        // The keys work again once the text field is left.
        let shell_focus = shell.read_with(cx, |shell, _| shell.focus_handle());
        cx.update(|window, _| window.focus(&shell_focus));
        cx.simulate_keystrokes("?");
        state.read_with(cx, |state, _| {
            assert_eq!(state.overlay, Some(Overlay::Help))
        });
        cx.simulate_keystrokes("escape /");
        state.read_with(cx, |state, _| {
            assert_eq!(state.overlay, Some(Overlay::Palette));
        });
        // Letters go into the search now.
        cx.simulate_input("n?");
        let query = shell.read_with(cx, |shell, cx| shell.palette.read(cx).query.clone());
        assert_eq!(query, "n?");
        cx.simulate_keystrokes("escape");
        cx.update(|window, _| window.focus(&shell_focus));
        cx.simulate_keystrokes("n");
        state.read_with(cx, |state, _| assert_eq!(state.view, ShellView::Ferris));
    }
}
