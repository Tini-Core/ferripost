//! Moving threads into a folder: asks which one, and moves them there with the
//! same undo as an archived mail.

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_db::repos::{self, MailAction};
use gpui::{Context, Window};

use super::ask_time::BorrowedFocus;
use crate::keyboard::Overlay;
use crate::overlays::folder_menu::{FolderChoice, FolderMenuEvent, moved_text};
use crate::shell::Shell;

/// The threads that wait for a folder while the menu is open.
#[derive(Default)]
pub(crate) struct FolderQuestion {
    thread_keys: Vec<String>,
    focus: BorrowedFocus,
}

impl Shell {
    pub(crate) fn connect_folder_menu(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.folder_menu.clone(),
            |shell, _, event: &FolderMenuEvent, cx| {
                shell.show_overlay(None, cx);
                let question = shell.folder_question.as_mut();
                let threads = question.map(|q| std::mem::take(&mut q.thread_keys));
                if let (FolderMenuEvent::Pick(folder), Some(threads)) = (event, threads) {
                    shell.move_threads(&threads, folder, cx);
                }
            },
        )
        .detach();
    }

    /// Asks for the folder that the threads belong in.
    pub(crate) fn choose_folder(&mut self, thread_keys: &[String], cx: &mut Context<Self>) {
        if thread_keys.is_empty() {
            return;
        }
        let query = self.mailbox_query(cx);
        let found = self.services.db().read_err(|conn| {
            let accounts = repos::accounts_of_threads(conn, thread_keys)?;
            // A server can't move mail to another one.
            let [account] = accounts[..] else {
                return Ok::<_, ferripost_db::DbError>(None);
            };
            let mut folders = repos::move_targets(conn, account)?;
            let shown = repos::shown_folders(conn, &query)?;
            folders.retain(|folder| !shown.contains(&folder.id));
            Ok(Some(folders))
        });
        let folders = match found {
            Ok(Some(folders)) if folders.is_empty() => {
                self.toast_key(StringKey::ToastMoveNoFolder, cx);
                return;
            }
            Ok(Some(folders)) => folders,
            Ok(None) => {
                self.toast_key(StringKey::ToastMoveOneAccount, cx);
                return;
            }
            Err(_) => {
                self.read_failed(cx);
                return;
            }
        };
        let lang = self.state.read(cx).language;
        let subject = match thread_keys {
            [thread] => {
                let rows = &self.inbox_list.read(cx).rows;
                let row = rows.iter().find(|row| row.thread_key == *thread);
                row.map(|row| row.subject.clone()).unwrap_or_default()
            }
            group => fmt(
                lang,
                StringKey::GroupCount,
                &[("n", &group.len().to_string())],
            ),
        };
        let choices = folders
            .into_iter()
            .map(|mut folder| {
                folder.path = self
                    .path_in_mailbox(folder.account_id, &folder.path)
                    .to_owned();
                FolderChoice::new(&folder, lang)
            })
            .collect();
        self.folder_menu
            .update(cx, |menu, cx| menu.open(subject, choices, cx));
        self.folder_question = Some(FolderQuestion {
            thread_keys: thread_keys.to_vec(),
            focus: BorrowedFocus::default(),
        });
        self.show_overlay(Some(Overlay::FolderMenu), cx);
        cx.notify();
    }

    fn move_threads(
        &mut self,
        thread_keys: &[String],
        folder: &FolderChoice,
        cx: &mut Context<Self>,
    ) {
        let text = moved_text(
            self.state.read(cx).language,
            thread_keys.len(),
            &folder.name,
        );
        self.stage_removal_as(thread_keys, MailAction::MoveTo(folder.id), text, cx);
    }

    /// Gives the keyboard to the menu, and back once it is closed.
    pub(crate) fn follow_folder_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.read(cx).overlay != Some(Overlay::FolderMenu) {
            if let Some(question) = self.folder_question.take() {
                question.focus.give_back(window, cx);
            }
        } else if let Some(question) = &mut self.folder_question {
            let menu = self.folder_menu.read(cx).focus_handle();
            question.focus.take(&menu, window, cx);
        }
    }
}

#[cfg(test)]
#[path = "move_mail_tests.rs"]
mod tests;
