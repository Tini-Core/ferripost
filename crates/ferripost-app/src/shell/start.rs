//! Builds the shell from what is stored and connects its views.

use std::sync::Arc;

use ferripost_core::{Language, ORG_CONFIG};
use ferripost_db::repos::{self, AccountRecord, Provider, SenderAddress};
use gpui::{AppContext as _, Context, WeakEntity, WindowAppearance};

use super::{AppState, Panes, Shell, ShellView};
use crate::app::dropped_changes::DroppedChanges;
use crate::app::senders::composer_senders;
use crate::app::services::LiveAppServices;
use crate::app::startup::StartupBackgroundScheduler;
use crate::calendar_ui::{
    CalendarSheet, CalendarSidebar, CalendarState, CalendarSummary, RailAgenda,
};
use crate::chrome::{CommandBar, Sidebar, ToastQueue, TopBar};
use crate::composer::{ComposeSheet, ComposerEnv};
use crate::lists::{InboxList, TasksList, WaitingList};
use crate::overlays::{
    FolderMenu, HelpOverlay, OverrideMenu, PaperPalette, TemplateMenu, TimeMenu, UnsubscribeDialog,
};
use crate::reader::{EmailSheet, FerrisRail, FerrisRailData, ReaderEnv, TaskSheet, WaitingSheet};
use crate::settings_ui::SettingsView;
use crate::theme::{Mode, Theme};
use crate::views::{
    AccountProvider, AddAccountDialog, FerrisConversationsPane, FerrisView, OnboardingAccount,
    OnboardingWizard, ReportProblemDialog, SyncProgress, UpdateNoticeBanner, UpdateNotices,
};

/// What the database knows when the window opens.
struct Stored {
    accounts: Vec<AccountRecord>,
    sender_addresses: Vec<SenderAddress>,
    onboarding_accounts: Vec<OnboardingAccount>,
    show_onboarding: bool,
    calendars: Vec<CalendarSummary>,
    calendar_accounts: Vec<(i64, String)>,
    dropped_changes: DroppedChanges,
    sidebar_open: bool,
    panes: Panes,
    /// Accounts or calendars are missing here because they can't be read.
    read_failed: bool,
}

impl Stored {
    fn read(services: &LiveAppServices) -> Self {
        let db = services.db();
        let accounts = services.account_records();
        let sender_addresses = db.read(repos::list_sender_addresses);
        let calendars = services.calendar_summaries();
        let calendar_accounts = services.calendar_accounts();
        let read_failed = accounts.is_err()
            || sender_addresses.is_err()
            || calendars.is_err()
            || calendar_accounts.is_err();
        // An account that can't be read is no reason to set up a new one.
        let show_onboarding = accounts.as_ref().is_ok_and(Vec::is_empty);
        let accounts = accounts.unwrap_or_default();
        let counts = db
            .read(repos::message_counts_by_account)
            .unwrap_or_default();
        let sidebar = db
            .read(|conn| repos::get_setting(conn, "ui.sidebarOpen"))
            .unwrap_or_default();
        Self {
            onboarding_accounts: accounts
                .iter()
                .map(|account| {
                    let mails = counts.get(&account.id).copied().unwrap_or(0);
                    onboarding_account(account, mails)
                })
                .collect(),
            accounts,
            sender_addresses: sender_addresses.unwrap_or_default(),
            show_onboarding,
            calendars: calendars.unwrap_or_default(),
            calendar_accounts: calendar_accounts.unwrap_or_default(),
            dropped_changes: db
                .read(|conn| Ok(DroppedChanges::known(conn)?))
                .unwrap_or_default(),
            sidebar_open: sidebar.as_deref() != Some("0"),
            panes: Panes::load(services),
            read_failed,
        }
    }
}

fn onboarding_account(account: &AccountRecord, message_count: u64) -> OnboardingAccount {
    OnboardingAccount {
        id: account.id,
        name: account.account_name.clone(),
        email: account.email.clone(),
        provider: match account.provider {
            Provider::Gmail => AccountProvider::Gmail,
            Provider::Microsoft => AccountProvider::Microsoft,
            Provider::Proton => AccountProvider::Proton,
            Provider::Imap => AccountProvider::Imap,
        },
        sync: SyncProgress::Ready,
        message_count,
    }
}

fn calendar_sidebar(
    env: ReaderEnv,
    state: CalendarState,
    calendars: Vec<CalendarSummary>,
    accounts: Vec<(i64, String)>,
    shell: WeakEntity<Shell>,
    cx: &mut Context<CalendarSidebar>,
) -> CalendarSidebar {
    CalendarSidebar::new(env, state, calendars, accounts, 0, cx)
        .on_select_day({
            let shell = shell.clone();
            move |day, _, cx| {
                let _ = shell.update(cx, |s, cx| {
                    s.calendar.view.set_anchor(day);
                    s.sync_calendar_state(cx);
                });
            }
        })
        .on_toggle_visible({
            let shell = shell.clone();
            move |id, _, cx| {
                let _ = shell.update(cx, |s, cx| {
                    s.calendar
                        .view
                        .set_visible(id, !s.calendar.view.is_visible(id));
                    s.sync_calendar_state(cx);
                });
            }
        })
}

fn calendar_sheet(
    env: ReaderEnv,
    state: CalendarState,
    calendars: Vec<CalendarSummary>,
    shell: WeakEntity<Shell>,
    cx: &mut Context<CalendarSheet>,
) -> CalendarSheet {
    let can_write = calendars.iter().any(|c| !c.read_only && c.holds_events());
    CalendarSheet::new(
        env,
        state,
        calendars,
        Vec::new(),
        can_write,
        false,
        false,
        cx,
    )
    .on_mode({
        let shell = shell.clone();
        move |mode, _, cx| {
            let _ = shell.update(cx, |s, cx| {
                s.calendar.view.set_mode(mode);
                s.sync_calendar_state(cx);
            });
        }
    })
    .on_shift({
        let shell = shell.clone();
        move |dir, _, cx| {
            let _ = shell.update(cx, |s, cx| {
                s.calendar.view.shift(dir);
                s.sync_calendar_state(cx);
            });
        }
    })
    .on_today({
        let shell = shell.clone();
        move |_, cx| {
            let _ = shell.update(cx, |s, cx| {
                s.calendar.view.go_today(chrono::Local::now().date_naive());
                s.sync_calendar_state(cx);
            });
        }
    })
    .on_new(move |_, cx| {
        let _ = shell.update(cx, |s, cx| s.new_event(cx));
    })
}

impl Shell {
    /// The live shell backed by the composition root's services.
    pub fn with_services(
        cx: &mut Context<Self>,
        services: Arc<LiveAppServices>,
        scheduler: Arc<StartupBackgroundScheduler>,
    ) -> Self {
        let error_log = services.error_log.clone();
        let mode = match cx.window_appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
            _ => Mode::Light,
        };
        let language = match ORG_CONFIG.defaults.as_ref().and_then(|d| d.language) {
            Some(ferripost_core::LanguageDefault::De) => Language::De,
            _ => Language::En,
        };
        let theme = Theme::Ferripost;
        let env = ComposerEnv::new(theme, mode, language);
        let reader_env = ReaderEnv::new(theme, mode, language);
        let stored = Stored::read(&services);
        let account_summaries = composer_senders(&stored.accounts, &stored.sender_addresses);
        let onboarding_accounts = stored.onboarding_accounts;
        let notices = UpdateNotices::from_org_config(&ORG_CONFIG, false);
        let state = cx.new(|_| AppState {
            theme,
            mode,
            sidebar_open: stored.sidebar_open,
            language,
            view: ShellView::Inbox,
            overlay: None,
            panes: stored.panes,
            text_scale: 1.,
        });
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let calendar_state = CalendarState::new(chrono::Local::now().date_naive());
        let shell = cx.weak_entity();
        let mut shell = Self {
            focus: cx.focus_handle(),
            state,
            services,
            show_onboarding: stored.show_onboarding,
            scheduler,
            accounts: stored.accounts,
            sender_addresses: stored.sender_addresses,
            mailbox: Default::default(),
            paint_watch: Default::default(),
            reading: Default::default(),
            previews: Default::default(),
            calendar: crate::app::calendar::CalendarDesk::new(
                stored.calendars.clone(),
                calendar_state.clone(),
            ),
            assistant: Default::default(),
            dictation: Default::default(),
            rail: Default::default(),
            toasts: ToastQueue::default(),
            sign_ins_told: Vec::new(),
            list_handle_focus: cx.focus_handle(),
            rail_handle_focus: cx.focus_handle(),
            toast_task: None,
            outgoing: Vec::new(),
            drafts: Default::default(),
            dropped_changes: stored.dropped_changes,
            encryption_planning: Default::default(),
            focused_once: false,
            inbox_signalled: false,
            top_bar: cx.new(|_| TopBar::new(theme, mode, language)),
            sidebar: cx.new(|cx| Sidebar::new(theme, mode, language).with_focus(cx)),
            command_bar: cx.new(|cx| CommandBar::new(theme, mode, language).with_focus(cx)),
            sidebar_task: None,
            oauth_task: None,
            event_task: None,
            inbox_list: cx.new(|cx| InboxList::new(theme, mode, language).with_focus(cx)),
            waiting_list: cx.new(|cx| WaitingList::new(theme, mode, language).with_focus(cx)),
            tasks_list: cx.new(|cx| TasksList::new(theme, mode, language).with_focus(cx)),
            calendar_sidebar: cx.new(|cx| {
                calendar_sidebar(
                    reader_env.clone(),
                    calendar_state.clone(),
                    stored.calendars.clone(),
                    stored.calendar_accounts.clone(),
                    shell.clone(),
                    cx,
                )
            }),
            ferris_conversations: cx.new(|cx| FerrisConversationsPane::new(env, cx)),
            email_sheet: cx.new(|cx| EmailSheet::new(reader_env.clone(), "", Vec::new(), cx)),
            waiting_sheet: cx.new(|cx| WaitingSheet::new(reader_env.clone(), None, cx)),
            task_sheet: cx.new(|cx| TaskSheet::new(reader_env.clone(), None, cx)),
            compose_sheet: cx.new(|cx| ComposeSheet::new(env, account_summaries, cx)),
            calendar_sheet: cx.new(|cx| {
                calendar_sheet(
                    reader_env.clone(),
                    calendar_state.clone(),
                    stored.calendars.clone(),
                    shell,
                    cx,
                )
            }),
            ferris_view: cx.new(|cx| FerrisView::new(env, cx)),
            settings: cx.new(|cx| {
                let mut settings = SettingsView::new(cx);
                settings.calendar_accounts = stored.calendar_accounts;
                settings
            }),
            ferris_rail: cx
                .new(|cx| FerrisRail::new(reader_env.clone(), FerrisRailData::default(), cx)),
            rail_agenda: cx.new(|cx| {
                RailAgenda::new(
                    reader_env.clone(),
                    &stored.calendars,
                    &[],
                    &Default::default(),
                    cx,
                )
            }),
            palette: cx.new(|cx| PaperPalette::new(theme, mode, language, cx).with_focus(cx)),
            help: cx.new(|cx| HelpOverlay::new(theme, mode, language).with_focus(cx)),
            override_menu: cx
                .new(|cx| OverrideMenu::new(theme, mode, language, String::new()).with_focus(cx)),
            time_menu: cx.new(|cx| TimeMenu::new(theme, mode, language, cx)),
            time_question: None,
            folder_menu: cx.new(|cx| FolderMenu::new(theme, mode, language, cx)),
            folder_question: None,
            template_menu: cx.new(|cx| TemplateMenu::new(theme, mode, language, cx)),
            template_question: None,
            unsubscribe: cx.new(|cx| UnsubscribeDialog::new(theme, mode, language, cx)),
            add_account: cx.new(|cx| AddAccountDialog::new(env, cx)),
            report_problem: cx.new(|cx| {
                ReportProblemDialog::from_org_config(
                    env,
                    error_log,
                    ferripost_core::ErrorReportEnv {
                        app_version: env!("CARGO_PKG_VERSION").to_owned(),
                        platform: std::env::consts::OS.to_owned(),
                        arch: std::env::consts::ARCH.to_owned(),
                        os_release: String::new(),
                        packaged: !cfg!(debug_assertions),
                    },
                    &ORG_CONFIG,
                    cx,
                )
            }),
            update_banner: cx.new(|cx| UpdateNoticeBanner::new(env, notices, cx)),
            onboarding: cx.new(|cx| OnboardingWizard::new(env, onboarding_accounts, cx)),
        };
        if stored.read_failed {
            shell.read_failed(cx);
        }
        // Before the first paint, so nothing moves.
        shell.show_sidebar(stored.sidebar_open, cx);
        shell.connect_mailbox(cx);
        shell.connect_diagnostics(cx);
        // An archive or delete still counts when the app quits right after it.
        cx.on_app_quit(|shell, cx| {
            shell.finish_removals(cx);
            shell.stop_ferris_writing(cx);
            shell.save_drafts(cx);
            shell.save_open_template(cx);
            shell.previews.close();
            async {}
        })
        .detach();
        shell.connect_preferences(cx);
        shell.connect_calendar(cx);
        shell.connect_accounts(cx);
        shell.connect_compose(cx);
        shell.connect_ferris(cx);
        shell.connect_search(cx);
        shell.connect_events(cx);
        shell.connect_rail(cx);
        shell.connect_toasts(cx);
        shell.connect_ai_status(cx);
        shell.connect_work(cx);
        shell.connect_time_menu(cx);
        shell.connect_folder_menu(cx);
        shell.connect_template_menu(cx);
        shell.connect_unsubscribe(cx);
        shell.pick_up_outbox(cx);
        shell.show_crash_notice(cx);
        shell.show_storage_notice(cx);
        shell.report_rejected_sign_ins(cx);
        shell.open_waiting_mail_links(cx);
        shell
    }
}
