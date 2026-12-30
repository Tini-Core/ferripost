//! The commands of the palette (⌘K): what is on offer, and what each one does.

use gpui::Context;

use ferripost_core::i18n::{StringKey, due_label, fmt, t};

use crate::composer::DictationEvent;
use crate::keyboard::Overlay;
use crate::keyboard::account_hotkey_for_index;
use crate::lists::Mbox;
use crate::overlays::{PaletteAction, PaletteCommand};
use crate::settings_ui::rows::SettingsPageId;
use crate::shell::{Shell, ShellView};

/// Prefixes of the commands that carry an id.
const NUDGE: &str = "nudge:";
const ACCOUNT: &str = "account:";

impl Shell {
    pub(super) fn connect_palette(&mut self, cx: &mut Context<Self>) {
        cx.subscribe(
            &self.palette.read(cx).dictation(),
            |shell, _, _: &DictationEvent, _| shell.stop_dictation(),
        )
        .detach();
        cx.subscribe(&self.palette, |shell, palette, event, cx| {
            match event {
                PaletteAction::Dictate => {
                    let strip = palette.read(cx).dictation();
                    shell.dictate(strip, cx, move |text, cx| {
                        palette.update(cx, |palette, cx| palette.insert_spoken(text, cx));
                    });
                    return;
                }
                PaletteAction::CancelDictation => {
                    shell.cancel_dictation(cx);
                    return;
                }
                PaletteAction::OpenThread(_)
                | PaletteAction::Ask(_)
                | PaletteAction::Command(_) => {}
            }
            shell.show_overlay(None, cx);
            match event {
                PaletteAction::OpenThread(key) => shell.jump_to_thread(key, cx),
                PaletteAction::Ask(question) => {
                    shell.set_view(ShellView::Ferris, cx);
                    shell.ferris_view.update(cx, |view, cx| {
                        view.set_query(question, cx);
                        view.ask(cx);
                    });
                }
                PaletteAction::Command(id) => shell.run_palette_command(id, cx),
                PaletteAction::Dictate | PaletteAction::CancelDictation => {}
            }
        })
        .detach();
    }

    /// The commands for the present state, the most likely ones first.
    pub(crate) fn palette_commands(&self, cx: &Context<Self>) -> Vec<PaletteCommand> {
        let lang = self.state.read(cx).language;
        let command = |id: &str, label: String, note: String, key: &str| PaletteCommand {
            id: id.to_owned(),
            label,
            note,
            key: (!key.is_empty()).then(|| key.to_owned()),
        };
        let fixed = |id: &str, label: StringKey, note: Option<StringKey>, key: &str| {
            let note = note.map_or("", |note| t(lang, note));
            command(id, t(lang, label).to_owned(), note.to_owned(), key)
        };
        let waiting = &self.waiting_list.read(cx).rows;
        let mut commands: Vec<PaletteCommand> = waiting
            .iter()
            .map(|row| {
                let note = match row.days_waiting {
                    0 => t(lang, StringKey::Today).to_owned(),
                    days => fmt(lang, StringKey::DaysSilent, &[("d", &days.to_string())]),
                };
                command(
                    &format!("{NUDGE}{}", row.message_id),
                    fmt(lang, StringKey::CmdReviewNudge, &[("name", &row.to_addr)]),
                    note,
                    "↵",
                )
            })
            .collect();

        let inbox = self.inbox_list.read(cx);
        let selected = inbox
            .rows
            .iter()
            .find(|row| Some(&row.thread_key) == inbox.selected_key.as_ref())
            .or(inbox.rows.first());
        if let Some(row) = selected {
            if inbox.mbox.holds_inbox_mail() {
                let label = fmt(lang, StringKey::CmdDictate, &[("name", &row.sender)]);
                let note = t(lang, StringKey::CmdHeroMove).to_owned();
                commands.push(command("dictate", label, note, "⌘D"));
                commands.push(fixed("snooze", StringKey::CmdSnooze, None, "b"));
            }
            commands.extend([
                fixed("move", StringKey::Move, None, "o"),
                fixed(
                    "summarize",
                    StringKey::CmdSummarize,
                    Some(StringKey::CmdSummarizeNote),
                    "⇧S",
                ),
                fixed(
                    "schedule-meeting",
                    StringKey::OtSchedule,
                    Some(StringKey::OtScheduleNote),
                    "",
                ),
            ]);
            let task = self.email_sheet.read(cx).suggested_task();
            if let Some(task) = task.filter(|task| !task.accepted) {
                let due = task.due.as_ref().map_or_else(String::new, |due| {
                    due_label(lang, due, chrono::Local::now()).text
                });
                let label = t(lang, StringKey::CmdAcceptTask).to_owned();
                commands.push(command("task-accept", label, due, "t"));
            }
            if self.email_sheet.read(cx).newsletter(cx).is_some() {
                commands.push(fixed("unsubscribe", StringKey::CmdUnsubscribe, None, ""));
            }
        }

        let open = fmt(
            lang,
            StringKey::CmdOpen,
            &[("n", &waiting.len().to_string())],
        );
        commands.extend([
            fixed("compose", StringKey::CmdCompose, None, "⌘N"),
            fixed("template", StringKey::ComposeTemplate, None, "⌘⇧T"),
            fixed("draft-back", StringKey::CmdBringDraftBack, None, ""),
            fixed("go-inbox", StringKey::CmdGoInbox, None, "⌘1"),
            command(
                "go-waiting",
                t(lang, StringKey::CmdGoWaiting).to_owned(),
                open,
                "⌘2",
            ),
            fixed("go-tasks", StringKey::CmdGoTasks, None, "⌘3"),
            fixed(
                "scan-tasks",
                StringKey::TaskScan,
                Some(StringKey::TaskScanNote),
                "",
            ),
            fixed("go-calendar", StringKey::CmdGoCalendar, None, "⌘4"),
            fixed(
                "style",
                StringKey::CmdYourStyle,
                Some(StringKey::CmdOnePerAddress),
                "",
            ),
            fixed(
                "signature",
                StringKey::CmdSig,
                Some(StringKey::CmdSigNote),
                "",
            ),
            fixed("account:all", StringKey::CmdFilterAll, None, "0"),
        ]);
        commands.extend(self.accounts.iter().enumerate().map(|(index, account)| {
            let name = account.account_name.to_lowercase();
            let key = account_hotkey_for_index(index).map(String::from);
            command(
                &format!("{ACCOUNT}{}", account.id),
                fmt(lang, StringKey::CmdFilterOnly, &[("name", &name)]),
                String::new(),
                &key.unwrap_or_default(),
            )
        }));
        commands.extend([
            fixed("folder-inbox", StringKey::CmdFolderInbox, None, ""),
            fixed("folder-snoozed", StringKey::CmdFolderSnoozed, None, ""),
            fixed("folder-sent", StringKey::CmdFolderSent, None, ""),
            fixed(
                "folder-spam",
                StringKey::CmdFolderSpam,
                Some(StringKey::CmdFolderSpamNote),
                "",
            ),
            fixed(
                "refresh",
                StringKey::CmdRefresh,
                Some(StringKey::CmdRefreshNote),
                "",
            ),
            fixed(
                "settings",
                StringKey::CmdOpenSettings,
                Some(StringKey::CmdSettingsNote),
                "⌘,",
            ),
            fixed(
                "add-account",
                StringKey::CmdAddAddress,
                Some(StringKey::CmdProviders),
                "",
            ),
            fixed("models", StringKey::CmdChooseModels, None, ""),
            fixed("tech", StringKey::CmdTech, Some(StringKey::CmdTechNote), ""),
            fixed("shortcuts", StringKey::CmdShortcuts, None, "?"),
            fixed("language", StringKey::CmdLanguage, None, ""),
            fixed("onboarding", StringKey::CmdReplayOnboarding, None, ""),
        ]);
        commands
    }

    fn run_palette_command(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(message) = id.strip_prefix(NUDGE) {
            self.set_view(ShellView::Waiting, cx);
            self.open_waiting_item(message, cx);
            return;
        }
        if let Some(account) = id.strip_prefix(ACCOUNT) {
            // "all" is not a number and shows every account.
            self.show_account(account.parse().ok(), cx);
            return;
        }
        match id {
            "dictate" => {
                if self.thread_for_command(cx).is_some() {
                    self.dictate_mail(cx);
                }
            }
            "template" => self.pick_template(cx),
            "summarize" => {
                if let Some(thread) = self.thread_for_command(cx) {
                    self.summarize(&thread, cx);
                }
            }
            "snooze" => {
                if let Some(thread) = self.thread_for_command(cx) {
                    self.choose_snooze_time(&[thread], cx);
                }
            }
            "move" => {
                if self.thread_for_command(cx).is_some() {
                    let targets = self.inbox_list.read(cx).targets();
                    self.choose_folder(&targets, cx);
                }
            }
            "task-accept" => self.decide_thread_task_suggestion(true, cx),
            "schedule-meeting" => {
                if self.thread_for_command(cx).is_some() {
                    self.schedule_meeting_from_thread(cx);
                }
            }
            "unsubscribe" => {
                self.set_view(ShellView::Inbox, cx);
                if let Some(mail) = self.email_sheet.read(cx).newsletter(cx) {
                    self.ask_to_unsubscribe(mail, cx);
                }
            }
            "compose" => self.new_compose(cx),
            "draft-back" => {
                if !self.bring_back_discarded(cx) {
                    self.toast_key(StringKey::ToastNothingUndo, cx);
                }
            }
            "go-inbox" => self.set_view(ShellView::Inbox, cx),
            "go-waiting" => self.set_view(ShellView::Waiting, cx),
            "go-tasks" => self.set_view(ShellView::Tasks, cx),
            "scan-tasks" => {
                self.set_view(ShellView::Tasks, cx);
                self.scan_for_tasks(cx);
            }
            "go-calendar" => self.set_view(ShellView::Calendar, cx),
            "folder-inbox" => self.show_mailbox(Mbox::Inbox, cx),
            "folder-snoozed" => self.show_mailbox(Mbox::Snoozed, cx),
            "folder-sent" => self.show_mailbox(Mbox::Sent, cx),
            "folder-spam" => self.show_mailbox(Mbox::Spam, cx),
            "refresh" => {
                self.sync_now(cx);
                self.toast_key(StringKey::ToastRefreshing, cx);
            }
            "settings" => self.set_view(ShellView::Settings, cx),
            "style" | "signature" => self.open_settings_page(SettingsPageId::Accounts, cx),
            "models" => self.open_settings_page(SettingsPageId::Ferris, cx),
            "tech" => self.open_settings_page(SettingsPageId::Help, cx),
            "add-account" => {
                self.add_account.update(cx, |dialog, cx| dialog.open(cx));
            }
            "shortcuts" => self.show_overlay(Some(Overlay::Help), cx),
            "language" => {
                self.toggle_language(cx);
                self.toast_key(StringKey::ToastLangSwitched, cx);
            }
            "onboarding" => {
                self.onboarding.update(cx, |wizard, cx| {
                    wizard.go_step(crate::views::ObStep::Welcome, cx);
                });
                self.show_onboarding = true;
                cx.notify();
            }
            _ => {}
        }
    }

    /// The conversation a mail command works on, shown in the inbox. Without a
    /// selection it is the first one.
    fn thread_for_command(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.set_view(ShellView::Inbox, cx);
        let list = self.inbox_list.read(cx);
        if let Some(key) = list.selected_key.clone() {
            return Some(key);
        }
        let key = list.rows.first()?.thread_key.clone();
        self.jump_to_thread(&key, cx);
        Some(key)
    }

    /// Shows one of the mailboxes, out of any folder.
    pub(crate) fn show_mailbox(&mut self, mbox: Mbox, cx: &mut Context<Self>) {
        self.paint_watch.clicked(ferripost_core::Pool::FolderSwitch);
        self.mailbox.folder_id = None;
        self.inbox_list.update(cx, |list, cx| {
            list.mbox = mbox;
            list.show_folders = false;
            list.folder_label = None;
            cx.notify();
        });
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.folder_tree.active_folder = None;
            sidebar.folder_tree.active_unified = None;
            cx.notify();
        });
        self.set_view(ShellView::Inbox, cx);
        self.load_mailbox(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services, test_shell};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn ids(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
        shell.update(cx, |shell, cx| {
            let commands = shell.palette_commands(cx);
            commands.into_iter().map(|command| command.id).collect()
        })
    }

    #[gpui::test]
    fn every_command_leads_somewhere(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, _lock, _db) = test_services(&dir).expect("services");
        seed_mail(services.db()).expect("seed");
        let (shell, cx) = test_shell(cx, services.clone());
        cx.run_until_parked();

        let ids = ids(&shell, cx);
        assert_eq!(ids[0], "dictate", "the open mail comes first");
        for id in ["account:all", "folder-spam", "models", "onboarding"] {
            assert!(ids.iter().any(|known| known == id), "{id}");
        }

        let mut run = |id: &str| {
            shell.update(cx, |shell, cx| shell.run_palette_command(id, cx));
            cx.run_until_parked();
            shell.read_with(cx, |shell, cx| {
                let inbox = shell.inbox_list.read(cx);
                let page = shell.settings.read(cx).page;
                (
                    shell.view(cx),
                    inbox.mbox,
                    inbox.account_filter.filter,
                    page,
                )
            })
        };
        assert_eq!(run("go-tasks").0, ShellView::Tasks);
        let (view, mbox, ..) = run("folder-spam");
        assert_eq!((view, mbox), (ShellView::Inbox, Mbox::Spam));
        assert_eq!(run("folder-snoozed").1, Mbox::Snoozed);
        assert_eq!(run("folder-inbox").1, Mbox::Inbox);
        let account = ids
            .iter()
            .filter_map(|id| id.strip_prefix(ACCOUNT)?.parse().ok())
            .next();
        assert!(account.is_some());
        assert_eq!(
            run(&format!("{ACCOUNT}{}", account.unwrap_or(0))).2,
            account
        );
        assert_eq!(run("account:all").2, None);
        let (view, _, _, page) = run("models");
        assert_eq!((view, page), (ShellView::Settings, SettingsPageId::Ferris));
        assert_eq!(run("tech").3, SettingsPageId::Help);

        run("shortcuts");
        let overlay = shell.read_with(cx, |shell, cx| shell.state.read(cx).overlay);
        assert_eq!(overlay, Some(Overlay::Help));
        shell.update(cx, |shell, cx| shell.run_palette_command("onboarding", cx));
        assert!(shell.read_with(cx, |shell, _| shell.shows_onboarding()));
    }

    #[gpui::test]
    fn one_overlay_takes_the_place_of_another(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, _lock, _db) = test_services(&dir).expect("services");
        seed_mail(services.db()).expect("seed");
        let (shell, cx) = test_shell(cx, services);
        cx.run_until_parked();
        for overlay in [Overlay::Palette, Overlay::Help] {
            shell.update(cx, |shell, cx| shell.show_overlay(Some(overlay), cx));
            cx.run_until_parked();
        }
        assert!(cx.debug_bounds("help-card").is_some());
        assert!(cx.debug_bounds("palette-card").is_none());
        cx.dispatch_action(crate::keyboard::EscapeCascade);
        assert!(!shell.read_with(cx, |shell, cx| shell.overlay_active(cx)));
    }

    #[gpui::test]
    fn summary_from_another_view_opens_the_inbox(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (services, _lock, _db) = test_services(&dir).expect("services");
        seed_mail(services.db()).expect("seed");
        let (shell, cx) = test_shell(cx, services.clone());
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            shell.set_view(ShellView::Tasks, cx);
            shell.run_palette_command("summarize", cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.view(cx), ShellView::Inbox);
            assert!(shell.inbox_list.read(cx).selected_key.is_some());
        });
    }
}
