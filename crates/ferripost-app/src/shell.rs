//! The interactive application shell: wires every implemented view
//! into one window — the chrome (top bar with the Spotlight trigger and AI
//! status, sidebar with the folder tree, command bar), the responsive
//! three-pane layout (list / center / ferris rail) with auto-collapse, pane
//! strips and drag resize, the view switching (Inbox, Waiting, Tasks,
//! Calendar, Ferris, Compose, Settings), the global overlays (paper palette,
//! help, override menu, add-account and report-problem dialogs, update
//! banner, toasts) and the keyboard system with the full `resolve_escape`
//! cascade and the `single_keys` suppression.
//!
//! The root window view wraps this shell in `views::AppLockGate` (see
//! `main`), which truly unmounts it while the app is locked. When no account
//! exists yet the shell renders `views::OnboardingWizard` instead of the
//! panes. Live data comes from `Arc<LiveAppServices>` (the composition
//! root), including in headless tests with an isolated database.
//! The pane and overlay rendering helpers live in
//! [`crate::app::shell_panes`] to keep this file scannable.

use crate::type_scale::TypeScale as _;
use std::collections::HashMap;
use std::sync::Arc;

use ferripost_core::{Language, ORG_CONFIG};
use ferripost_db::repos::AccountRecord;
use gpui::{
    App, Context, Entity, FocusHandle, Window, WindowAppearance, actions, div, prelude::*, rgb,
};

use crate::app::menus::{OpenAddAccount, OpenReportProblem};
use crate::app::services::LiveAppServices;
use crate::app::startup::StartupBackgroundScheduler;
use crate::calendar_ui::{
    CalendarSheet, CalendarSidebar, CalendarState as CalendarViewState, CalendarSummary, RailAgenda,
};
use crate::chrome::{CommandBar, DragEnd, PaneDrag, PaneId, Sidebar, ToastQueue, TopBar};
use crate::composer::{AccountSummary, ComposeSheet, Composer as _, ComposerEnv};
use crate::keyboard::{
    ArchiveMail, CalendarState as EscapeCalendarState, ComposerState, DeleteMail, Dictate,
    EscapeCascade, EscapeState, EscapeTarget, ForwardMail, GoCalendar, GoFerris, GoInbox, GoTasks,
    GoWaiting, NewCompose, OpenHelp, OpenOverrideMenu, OpenPalette, OpenSettings, ReplyAllMail,
    ReplyMail, TextSizeDown, TextSizeReset, TextSizeUp, ToggleFerrisBar, UndoAction,
    View as KeyView, resolve_escape,
};
use crate::lists::{InboxList, TasksList, WaitingList};
use crate::overlays::{HelpOverlay, OverrideMenu, PaperPalette};
use crate::reader::{EmailSheet, FerrisRail, FerrisRailData, ReaderEnv, TaskSheet, WaitingSheet};
use crate::settings_ui::{SettingsBack, SettingsView};
use crate::theme::{Mode, Theme};
use crate::views::{
    AccountProvider, AddAccountDialog, FerrisConversationsPane, FerrisView, OnboardingAccount,
    OnboardingWizard, ReportProblemDialog, SyncProgress, UpdateNoticeBanner, UpdateNotices,
};

actions!(ferripost, [ToggleSidebar, NextTheme, ToggleMode]);

pub const SIDEBAR: f32 = 208.;
pub const LIST: f32 = 368.;
pub const CENTER: f32 = 520.;
pub const RAIL: f32 = 290.;
pub const MIN_WIDTH: f32 = SIDEBAR + CENTER + 2. * crate::chrome::STRIP_WIDTH;

/// The shell's top-level views (the left/center panes switch by these).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ShellView {
    Inbox,
    Waiting,
    Tasks,
    Calendar,
    Ferris,
    Compose,
    Settings,
}

impl ShellView {
    /// Stable per-view key in `ui.railByView`.
    pub fn settings_key(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Waiting => "waiting",
            Self::Tasks => "tasks",
            Self::Calendar => "calendar",
            Self::Ferris => "chat",
            Self::Compose => "compose",
            Self::Settings => "settings",
        }
    }

    /// The view behind a `ui.railByView` JSON key.
    pub fn from_settings_key(key: &str) -> Option<Self> {
        Some(match key {
            "inbox" => Self::Inbox,
            "waiting" => Self::Waiting,
            "tasks" => Self::Tasks,
            "calendar" => Self::Calendar,
            "chat" => Self::Ferris,
            "compose" => Self::Compose,
            "settings" => Self::Settings,
            _ => return None,
        })
    }

    /// Whether Ferris rail starts open in this view (`RAIL_OPEN_BY_DEFAULT`:
    /// reading and writing mail keep Ferris at hand).
    pub fn rail_open_by_default(self) -> bool {
        matches!(self, Self::Inbox | Self::Compose)
    }
}

pub(crate) struct AppState {
    pub theme: Theme,
    pub mode: Mode,
    pub sidebar_open: bool,
    pub language: Language,
    pub view: ShellView,
    pub palette_open: bool,
    pub help_open: bool,
    pub override_menu_open: bool,
    pub list_open: bool,
    pub list_width: f32,
    /// Ferris rail's open state PER VIEW (`ui.railByView`; a missing entry
    /// means the view's default). Replaces the old single global flag so the
    /// Calendar view can keep the rail closed while the Inbox keeps it open.
    pub rail_by_view: HashMap<ShellView, bool>,
    /// Columns the user explicitly expanded from their strip — they never
    /// auto-collapse for lack of space (session state, not persisted).
    pub pinned_panes: Vec<PaneId>,
    pub rail_width: f32,
    pub text_scale: f32,
}

impl AppState {
    fn overlay_open(&self) -> bool {
        self.palette_open || self.help_open || self.override_menu_open
    }

    /// Whether Ferris rail is open in the CURRENT view (`railOpen`).
    pub fn rail_open(&self) -> bool {
        self.rail_by_view
            .get(&self.view)
            .copied()
            .unwrap_or_else(|| self.view.rail_open_by_default())
    }

    /// Sets Ferris rail's open state for the CURRENT view.
    pub fn set_rail_open(&mut self, open: bool) {
        self.rail_by_view.insert(self.view, open);
    }
}

/// Read the following frame preferences at startup — `ui.sidebarOpen`,
/// `ui.showList`, `ui.railByView` and `ui.paneWidths` from the settings table.
#[derive(Default)]
struct FrameSettings {
    sidebar_open: Option<bool>,
    show_list: Option<bool>,
    rail_by_view: HashMap<ShellView, bool>,
    list_width: Option<f32>,
    rail_width: Option<f32>,
}

fn load_frame_settings(services: &LiveAppServices) -> FrameSettings {
    let mut out = FrameSettings::default();
    let read = services.db().read(|conn| {
        use ferripost_db::DbError;
        Ok((
            ferripost_db::repos::get_setting(conn, "ui.sidebarOpen")
                .map_err(DbError::into_rusqlite)?,
            ferripost_db::repos::get_setting(conn, "ui.showList")
                .map_err(DbError::into_rusqlite)?,
            ferripost_db::repos::get_setting(conn, "ui.railByView")
                .map_err(DbError::into_rusqlite)?,
            ferripost_db::repos::get_setting(conn, "ui.paneWidths")
                .map_err(DbError::into_rusqlite)?,
        ))
    });
    let Ok((sidebar, show_list, rail_by_view, pane_widths)) = read else {
        return out;
    };
    out.sidebar_open = sidebar.as_deref().map(|raw| raw != "0");
    out.show_list = show_list.as_deref().map(|raw| raw != "0");
    if let Some(raw) = rail_by_view
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&raw)
    {
        for (key, value) in &map {
            if let Some(view) = ShellView::from_settings_key(key)
                && let Some(open) = value.as_bool()
            {
                out.rail_by_view.insert(view, open);
            }
        }
    }
    if let Some(raw) = pane_widths
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&raw)
    {
        // Broken values keep the defaults, like the renderer.
        out.list_width = map
            .get("list")
            .and_then(serde_json::Value::as_f64)
            .map(|w| crate::chrome::clamp_pane_width(PaneId::List, w as f32));
        out.rail_width = map
            .get("rail")
            .and_then(serde_json::Value::as_f64)
            .map(|w| crate::chrome::clamp_pane_width(PaneId::Rail, w as f32));
    }
    out
}

/// The `ui.railByView` JSON of the state's explicit per-view choices.
fn rail_by_view_json(state: &AppState) -> String {
    let map: serde_json::Map<String, serde_json::Value> = state
        .rail_by_view
        .iter()
        .map(|(view, open)| {
            (
                view.settings_key().to_owned(),
                serde_json::Value::Bool(*open),
            )
        })
        .collect();
    serde_json::Value::Object(map).to_string()
}

/// The `ui.paneWidths` JSON (rounded integers, like the renderer).
fn pane_widths_json(state: &AppState) -> String {
    serde_json::json!({
        "list": state.list_width.round() as i64,
        "rail": state.rail_width.round() as i64,
    })
    .to_string()
}

/// The interactive shell view, constructed through [`Shell::with_services`]
/// (the live composition root); the root window wraps it in
/// `views::AppLockGate`. The pane/overlay rendering and the env-refresh live
/// in [`crate::app::shell_panes`].
pub struct Shell {
    pub(crate) state: Entity<AppState>,
    focus: FocusHandle,
    pub(crate) services: Arc<LiveAppServices>,
    pub(crate) show_onboarding: bool,
    scheduler: Arc<StartupBackgroundScheduler>,
    pub(crate) accounts: Vec<AccountRecord>,
    pub(crate) calendars: Vec<CalendarSummary>,
    pub(crate) calendar_state: CalendarViewState,
    pub(crate) calendar_task: Option<gpui::Task<()>>,
    pub(crate) toasts: ToastQueue,
    pub(crate) drag: Option<(PaneId, PaneDrag)>,
    /// Keyboard focus for pane resizing and collapse.
    pub(crate) list_handle_focus: FocusHandle,
    pub(crate) rail_handle_focus: FocusHandle,
    /// The rail/agenda live-refresh subscription (rail_wire).
    pub(crate) rail_task: Option<gpui::Task<()>>,
    /// The toast expiry/countdown ticker (rail_wire).
    pub(crate) toast_task: Option<gpui::Task<()>>,
    /// Waits for answers to invitations that are due.
    pub(crate) held_answers_task: Option<gpui::Task<()>>,
    /// The running AI-health probe, if any (rail_wire).
    pub(crate) ai_probe_task: Option<gpui::Task<()>>,
    /// The last probed AI health shown in the top bar.
    pub(crate) ai_health: Option<crate::chrome::AiHealth>,
    /// Toast id sequence for shell-pushed toasts (1 and 2 are taken by the
    /// read-failed and dictation toasts).
    pub(crate) toast_seq: u64,
    /// Mails sent in this session, the latest first.
    pub(crate) outgoing: Vec<crate::app::sending::OutgoingMail>,
    /// The thread whose stored reply opens again with it.
    pub(crate) reopen_reply: Option<String>,
    /// The new mail that made room for another one, by its key.
    pub(crate) draft_aside: Option<String>,
    /// When the last draft was discarded.
    pub(crate) discarded_at_ms: i64,
    /// The user was told that a draft can't be stored.
    pub(crate) draft_unsaved: bool,
    /// Whether the open reply has a stored draft.
    pub(crate) inline_reply_stored: bool,
    /// The link of a mail that waits for "Open anyway".
    pub(crate) suspicious_link: Option<String>,
    /// The draft thread keys in display order (rail row index → thread).
    pub(crate) rail_draft_keys: Vec<String>,
    /// The waiting follow-up message ids in display order (rail row index → id).
    pub(crate) rail_waiting_ids: Vec<String>,
    /// The compose editor currently observed for live rail drafts.
    pub(crate) observed_editor: Option<Entity<crate::composer::RichEditorView>>,
    /// The active folder selected in the sidebar folder tree (`None` = unified/inbox).
    pub(crate) active_folder_id: Option<i64>,
    /// Subscription to the current `EmailSheet` entity.
    pub(crate) email_sheet_subscription: Option<gpui::Subscription>,
    /// Active inline reply card metadata (`EmailSheet` reply slot).
    /// What the reader shows, so a background refresh leaves it alone.
    pub(crate) shown_thread: Option<crate::app::open_thread::ShownThread>,
    /// The thread that the user chose, so it counts as read once it is open.
    pub(crate) read_on_open: Option<String>,
    /// The open thread that the user marked as unread again.
    pub(crate) keep_unread: Option<String>,
    /// What was already requested from the server for the open thread.
    pub(crate) fetched_for: Option<(String, std::collections::HashSet<i64>)>,
    pub(crate) inline_images: Arc<crate::app::open_thread::InlineImageCache>,
    /// An archived or deleted thread that can still come back.
    pub(crate) pending_removal: Option<crate::app::mail_actions::PendingRemoval>,
    /// Messages the decision model was already asked about.
    pub(crate) threat_checks: std::collections::HashSet<i64>,
    pub(crate) dropped_changes: crate::app::dropped_changes::DroppedChanges,
    /// Watches which calendar the open event editor has chosen.
    pub(crate) edited_calendar: Option<gpui::Subscription>,
    pub(crate) inline_reply_thread: Option<String>,
    pub(crate) inline_reply_account: Option<i64>,
    pub(crate) inline_reply_subscription: Option<Vec<gpui::Subscription>>,
    pub(crate) encryption_planning: crate::app::recipients::EncryptionPlanning,
    /// Saves what is being written shortly after the last change.
    pub(crate) draft_save: Option<gpui::Task<()>>,
    pub(crate) ferris_writing: Option<crate::app::ferris_writes::FerrisWriting>,
    focused_once: bool,
    inbox_signalled: bool,
    // Chrome.
    pub(crate) top_bar: Entity<TopBar>,
    pub(crate) sidebar: Entity<Sidebar>,
    pub(crate) command_bar: Entity<CommandBar>,
    // Left pane.
    pub(crate) mailbox_task: Option<gpui::Task<()>>,
    pub(crate) sidebar_task: Option<gpui::Task<()>>,
    pub(crate) task_scan_task: Option<gpui::Task<()>>,
    pub(crate) thread_task: Option<gpui::Task<()>>,
    /// The active search task; replacing it cancels stale result delivery.
    /// Read by the wiring tests; the drop-on-replace is the cancel mechanism.
    pub(crate) search_task: Option<gpui::Task<()>>,
    /// Counts how far the index is.
    pub(crate) index_status_task: Option<gpui::Task<()>>,
    pub(crate) dictation_task: Option<gpui::Task<()>>,
    pub(crate) dictation_stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Shows the running dictation.
    pub(crate) dictation_strip: Option<Entity<crate::composer::DictationStrip>>,
    pub(crate) oauth_task: Option<gpui::Task<()>>,
    pub(crate) ferris_task: Option<gpui::Task<()>>,
    pub(crate) event_task: Option<gpui::Task<()>>,
    pub(crate) mailbox_limit: usize,
    pub(crate) inbox_list: Entity<InboxList>,
    pub(crate) waiting_list: Entity<WaitingList>,
    pub(crate) tasks_list: Entity<TasksList>,
    pub(crate) calendar_sidebar: Entity<CalendarSidebar>,
    pub(crate) ferris_conversations: Entity<FerrisConversationsPane>,
    // Center pane.
    pub(crate) email_sheet: Entity<EmailSheet>,
    pub(crate) waiting_sheet: Entity<WaitingSheet>,
    pub(crate) task_sheet: Entity<TaskSheet>,
    pub(crate) compose_sheet: Entity<ComposeSheet>,
    pub(crate) calendar_sheet: Entity<CalendarSheet>,
    pub(crate) ferris_view: Entity<FerrisView>,
    pub(crate) settings: Entity<SettingsView>,
    // Right pane.
    pub(crate) ferris_rail: Entity<FerrisRail>,
    pub(crate) rail_agenda: Entity<RailAgenda>,
    // Overlays.
    pub(crate) palette: Entity<PaperPalette>,
    pub(crate) help: Entity<HelpOverlay>,
    pub(crate) override_menu: Entity<OverrideMenu>,
    pub(crate) add_account: Entity<AddAccountDialog>,
    pub(crate) report_problem: Entity<ReportProblemDialog>,
    pub(crate) update_banner: Entity<UpdateNoticeBanner>,
    pub(crate) onboarding: Entity<OnboardingWizard>,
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
        let dropped_changes = services
            .db()
            .read(crate::app::dropped_changes::DroppedChanges::known)
            .unwrap_or_default();
        let account_result = services.account_records();
        let calendar_result = services.calendar_summaries();
        let account_names = services.calendar_accounts();
        let read_failed =
            account_result.is_err() || calendar_result.is_err() || account_names.is_err();
        let show_onboarding = account_result.as_ref().is_ok_and(Vec::is_empty);
        let accounts = account_result.unwrap_or_default();
        let calendars = calendar_result.unwrap_or_default();
        let account_names = account_names.unwrap_or_default();
        let account_summaries: Vec<AccountSummary> = accounts
            .iter()
            .map(|account| AccountSummary {
                id: account.id,
                name: account.account_name.clone(),
                email: account.email.clone(),
            })
            .collect();
        let msg_counts = services
            .db()
            .read(|conn| {
                ferripost_db::repos::message_counts_by_account(conn)
                    .map_err(ferripost_db::DbError::into_rusqlite)
            })
            .unwrap_or_default();
        let onboarding_accounts: Vec<OnboardingAccount> = accounts
            .iter()
            .map(|account| OnboardingAccount {
                id: account.id,
                name: account.account_name.clone(),
                email: account.email.clone(),
                provider: match account.provider {
                    ferripost_db::repos::Provider::Gmail => AccountProvider::Gmail,
                    ferripost_db::repos::Provider::Microsoft => AccountProvider::Microsoft,
                    ferripost_db::repos::Provider::Proton => AccountProvider::Proton,
                    ferripost_db::repos::Provider::Imap => AccountProvider::Imap,
                },
                sync: SyncProgress::Ready,
                message_count: msg_counts.get(&account.id).copied().unwrap_or(0),
            })
            .collect();
        let notices = UpdateNotices::from_org_config(&ORG_CONFIG, false);
        // Load pane visibility and widths before first paint.
        let frame = load_frame_settings(&services);
        let sidebar_open = frame.sidebar_open.unwrap_or(true);
        let state = cx.new(|_| AppState {
            theme,
            mode,
            sidebar_open,
            language,
            view: ShellView::Inbox,
            palette_open: false,
            help_open: false,
            override_menu_open: false,
            list_open: frame.show_list.unwrap_or(true),
            list_width: frame.list_width.unwrap_or(LIST),
            rail_by_view: frame.rail_by_view,
            pinned_panes: Vec::new(),
            rail_width: frame.rail_width.unwrap_or(RAIL),
            text_scale: 1.,
        });
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let calendar_state = CalendarViewState::new(chrono::Local::now().date_naive());
        let shell_handle = cx.weak_entity();
        let mut shell = Self {
            focus: cx.focus_handle(),
            state,
            services,
            show_onboarding,
            scheduler,
            accounts,
            calendars: calendars.clone(),
            calendar_task: None,
            calendar_state: calendar_state.clone(),
            toasts: ToastQueue {
                current: None,
                queue: Vec::new(),
            },
            drag: None,
            list_handle_focus: cx.focus_handle(),
            rail_handle_focus: cx.focus_handle(),
            rail_task: None,
            toast_task: None,
            held_answers_task: None,
            ai_probe_task: None,
            ai_health: None,
            toast_seq: 100,
            outgoing: Vec::new(),
            reopen_reply: None,
            draft_aside: None,
            discarded_at_ms: 0,
            draft_unsaved: false,
            inline_reply_stored: false,
            suspicious_link: None,
            rail_draft_keys: Vec::new(),
            rail_waiting_ids: Vec::new(),
            observed_editor: None,
            active_folder_id: None,
            email_sheet_subscription: None,
            shown_thread: None,
            read_on_open: None,
            keep_unread: None,
            fetched_for: None,
            inline_images: Arc::default(),
            pending_removal: None,
            threat_checks: std::collections::HashSet::new(),
            dropped_changes,
            edited_calendar: None,
            inline_reply_thread: None,
            inline_reply_account: None,
            inline_reply_subscription: None,
            encryption_planning: Default::default(),
            ferris_writing: None,
            draft_save: None,
            focused_once: false,
            inbox_signalled: false,
            top_bar: cx.new(|_| TopBar::new(theme, mode, language)),
            sidebar: cx.new(|cx| Sidebar::new(theme, mode, language).with_focus(cx)),
            command_bar: cx.new(|cx| CommandBar::new(theme, mode, language).with_focus(cx)),
            mailbox_task: None,
            sidebar_task: None,
            task_scan_task: None,
            thread_task: None,
            search_task: None,
            index_status_task: None,
            dictation_task: None,
            dictation_stop: None,
            dictation_strip: None,
            oauth_task: None,
            ferris_task: None,
            event_task: None,
            mailbox_limit: crate::app::mailbox::MAILBOX_PAGE,
            inbox_list: cx.new(|cx| InboxList::new(theme, mode, language).with_focus(cx)),
            waiting_list: cx.new(|cx| WaitingList::new(theme, mode, language).with_focus(cx)),
            tasks_list: cx.new(|cx| TasksList::new(theme, mode, language).with_focus(cx)),
            calendar_sidebar: cx.new(|cx| {
                CalendarSidebar::new(
                    reader_env.clone(),
                    calendar_state.clone(),
                    calendars.clone(),
                    account_names.clone(),
                    0,
                    cx,
                )
                .on_select_day({
                    let shell = shell_handle.clone();
                    move |day, _, cx| {
                        let _ = shell.update(cx, |s, cx| {
                            s.calendar_state.set_anchor(day);
                            s.sync_calendar_state(cx);
                        });
                    }
                })
                .on_toggle_visible({
                    let shell = shell_handle.clone();
                    move |id, _, cx| {
                        let _ = shell.update(cx, |s, cx| {
                            s.calendar_state
                                .set_visible(id, !s.calendar_state.is_visible(id));
                            s.sync_calendar_state(cx);
                        });
                    }
                })
            }),
            ferris_conversations: cx.new(|cx| FerrisConversationsPane::new(env, cx)),
            email_sheet: cx.new(|cx| EmailSheet::new(reader_env.clone(), "", Vec::new(), cx)),
            waiting_sheet: cx.new(|cx| WaitingSheet::new(reader_env.clone(), None, cx)),
            task_sheet: cx.new(|cx| TaskSheet::new(reader_env.clone(), None, cx)),
            compose_sheet: cx.new(|cx| ComposeSheet::new(env, account_summaries, cx)),
            calendar_sheet: cx.new(|cx| {
                CalendarSheet::new(
                    reader_env.clone(),
                    calendar_state.clone(),
                    calendars.clone(),
                    Vec::new(),
                    calendars.iter().any(|c| !c.read_only && c.holds_events()),
                    false,
                    false,
                    cx,
                )
                .on_mode({
                    let shell = shell_handle.clone();
                    move |mode, _, cx| {
                        let _ = shell.update(cx, |s, cx| {
                            s.calendar_state.set_mode(mode);
                            s.sync_calendar_state(cx);
                        });
                    }
                })
                .on_shift({
                    let shell = shell_handle.clone();
                    move |dir, _, cx| {
                        let _ = shell.update(cx, |s, cx| {
                            s.calendar_state.shift(dir);
                            s.sync_calendar_state(cx);
                        });
                    }
                })
                .on_today({
                    let shell = shell_handle.clone();
                    move |_, cx| {
                        let _ = shell.update(cx, |s, cx| {
                            s.calendar_state.go_today(chrono::Local::now().date_naive());
                            s.sync_calendar_state(cx);
                        });
                    }
                })
                .on_new(move |_, cx| {
                    let _ = shell_handle.update(cx, |s, cx| s.new_event(cx));
                })
            }),
            ferris_view: cx.new(|cx| FerrisView::new(env, cx)),
            settings: cx.new(|cx| {
                let mut settings = SettingsView::new(cx);
                settings.calendar_accounts = account_names;
                settings
            }),
            ferris_rail: cx
                .new(|cx| FerrisRail::new(reader_env.clone(), FerrisRailData::default(), cx)),
            rail_agenda: cx.new(|cx| {
                RailAgenda::new(reader_env.clone(), &calendars, &[], &Default::default(), cx)
            }),
            palette: cx.new(|cx| PaperPalette::new(theme, mode, language, cx).with_focus(cx)),
            help: cx.new(|cx| HelpOverlay::new(theme, mode, language).with_focus(cx)),
            override_menu: cx
                .new(|cx| OverrideMenu::new(theme, mode, language, String::new()).with_focus(cx)),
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
        if read_failed {
            shell.read_failed(cx);
        }
        if !sidebar_open {
            // The remembered collapsed sidebar applies before the first paint.
            shell.sidebar.update(cx, |sidebar, cx| {
                sidebar.open = false;
                cx.notify();
            });
            shell.top_bar.update(cx, |bar, cx| {
                bar.sidebar_open = false;
                cx.notify();
            });
        }
        shell.connect_mailbox(cx);
        // An archive or delete still counts when the app quits right after it.
        cx.on_app_quit(|shell, cx| {
            shell.commit_removal(cx);
            shell.stop_ferris_writing(cx);
            shell.save_drafts(cx);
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
        shell.pick_up_outbox(cx);
        shell.show_storage_notice(cx);
        shell
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The current top-level view. Exercised by the integration tests and
    /// the menu wiring.
    pub fn view(&self, cx: &App) -> ShellView {
        self.state.read(cx).view
    }

    /// Whether a dialog, the palette or the like lies over the whole window.
    pub fn overlay_active(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        state.overlay_open()
            || self.add_account.read(cx).is_open()
            || self.report_problem.read(cx).is_open()
    }

    /// True when the onboarding wizard replaces the panes (live shell with
    /// no account yet).
    pub fn shows_onboarding(&self) -> bool {
        self.show_onboarding
    }

    pub(crate) fn change(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut AppState)) {
        self.state.update(cx, |state, cx| {
            f(state);
            cx.notify();
        });
    }

    /// Pushes the shell's calendar state into the calendar views.
    pub(crate) fn sync_calendar_state(&mut self, cx: &mut Context<Self>) {
        // A toolbar/sidebar click still borrows its entity here. Reconcile
        // both children after the listener returns, using the latest state.
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.load_calendar(cx);
                let state = shell.calendar_state.clone();
                shell.calendar_sheet.update(cx, |sheet, cx| {
                    sheet.env.now = chrono::Local::now();
                    sheet.set_state(state.clone(), cx)
                });
                shell
                    .calendar_sidebar
                    .update(cx, |sidebar, cx| sidebar.set_state(state, cx));
            });
        });
    }

    pub(crate) fn set_view(&mut self, view: ShellView, cx: &mut Context<Self>) {
        use crate::chrome::NavId;
        // P1-17: leaving the composer autosaves the active draft.
        if self.view(cx) == ShellView::Compose && view != ShellView::Compose {
            self.save_compose_draft(cx);
        }
        if self.view(cx) == ShellView::Inbox && view != ShellView::Inbox {
            self.save_inline_reply_draft(cx);
        }
        if self.view(cx) == ShellView::Settings && view != ShellView::Settings {
            self.settings
                .update(cx, |settings, _| settings.clear_sensitive_fields());
        }
        if self.view(cx) != view {
            self.cancel_dictation(cx);
            if view == ShellView::Settings {
                self.hydrate_settings_panels(cx);
            }
        }
        self.focused_once = false;
        self.change(cx, |state| state.view = view);
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.active = match view {
                ShellView::Inbox | ShellView::Compose => NavId::Inbox,
                ShellView::Waiting => NavId::Waiting,
                ShellView::Tasks => NavId::Tasks,
                ShellView::Calendar => NavId::Calendar,
                ShellView::Ferris => NavId::AskFerris,
                ShellView::Settings => NavId::Settings,
            };
            cx.notify();
        });
        if view == ShellView::Calendar {
            self.sync_calendar_state(cx);
        }
        cx.notify();
    }

    /// The full Esc cascade: palette → help → override menu →
    /// modal dialogs (confirm → add-account → report) → update notices →
    /// onboarding → ferris query → calendar sub-states → compose → settings →
    /// waiting. An open dialog always takes precedence over the view behind.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if !self.overlay_active(cx) && self.stop_ferris_or_dictation(cx) {
            return;
        }
        let ferris_query = !self.ferris_view.read(cx).query().is_empty();
        let composer = if let Some(card) = self.email_sheet.read(cx).reply_card() {
            let editor = card.read(cx).editor();
            let text_empty = editor.read(cx).document().to_plain_text().trim().is_empty();
            ComposerState {
                mode_active: true,
                thread_open: self.inline_reply_thread.is_some(),
                text_empty,
            }
        } else {
            ComposerState::default()
        };
        let target = {
            let state = self.state.read(cx);
            let calendar = &self.calendar_state;
            let view = match state.view {
                ShellView::Inbox => Some(KeyView::Inbox),
                ShellView::Waiting => Some(KeyView::Waiting),
                ShellView::Tasks => Some(KeyView::Tasks),
                ShellView::Calendar => Some(KeyView::Calendar),
                ShellView::Ferris => Some(KeyView::Chat),
                ShellView::Compose => Some(KeyView::Compose),
                ShellView::Settings => Some(KeyView::Settings),
            };
            let escape = EscapeState {
                palette_open: state.palette_open,
                help_open: state.help_open,
                override_menu_open: state.override_menu_open,
                onboarding_open: self.shows_onboarding(),
                update_notices_open: self.update_banner.read(cx).notices().current().is_some(),
                report_problem_open: self.report_problem.read(cx).is_open(),
                add_account_open: self.add_account.read(cx).is_open(),
                confirm_dialog_open: calendar.delete_target.is_some(),
                view,
                ferris_query,
                calendar: EscapeCalendarState {
                    delete_target: calendar.delete_target.is_some(),
                    quick: calendar.quick_create.is_some(),
                    editor: calendar.editor_state.is_some(),
                    sel_key: calendar.selected_key.is_some(),
                },
                composer,
                typing: false,
            };
            resolve_escape(&escape)
        };
        match target {
            EscapeTarget::ClosePalette => {
                self.focused_once = false;
                self.palette.update(cx, |palette, cx| {
                    palette.closed = true;
                    cx.notify();
                });
                self.cancel_dictation(cx);
                self.change(cx, |state| state.palette_open = false);
            }
            EscapeTarget::CloseHelp => {
                self.help.update(cx, |help, cx| {
                    help.closed = true;
                    cx.notify();
                });
                self.change(cx, |state| state.help_open = false);
            }
            EscapeTarget::CloseOverrideMenu => {
                self.override_menu.update(cx, |menu, cx| {
                    menu.closed = true;
                    cx.notify();
                });
                self.change(cx, |state| state.override_menu_open = false);
            }
            EscapeTarget::CloseConfirmDialog => {
                // The calendar delete confirmation is the confirm dialog.
                self.calendar_state.delete_target = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CloseAddAccount => {
                self.add_account.update(cx, |dialog, cx| dialog.close(cx));
            }
            EscapeTarget::CloseReportProblem => {
                self.report_problem
                    .update(cx, |dialog, cx| dialog.close(cx));
            }
            EscapeTarget::CloseUpdateNotices => {
                self.update_banner
                    .update(cx, |banner, cx| banner.dismiss(cx));
            }
            EscapeTarget::OnboardingEscape => {
                // The onboarding wizard handles Esc itself; nothing to close
                // at the shell level.
            }
            EscapeTarget::FerrisQueryClear => {
                self.ferris_view
                    .update(cx, |view, cx| view.set_query("", cx));
            }
            EscapeTarget::CalendarDeleteTarget => {
                self.calendar_state.delete_target = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CalendarQuickCreate => {
                self.calendar_state.quick_create = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CalendarEditor => {
                if self
                    .calendar_sheet
                    .update(cx, |sheet, cx| sheet.dismiss_editor_dialog(cx))
                {
                    return;
                }
                self.calendar_state.close_editor();
                self.sync_calendar_state(cx);
            }
            EscapeTarget::CalendarSelection => {
                self.calendar_state.selected_key = None;
                self.sync_calendar_state(cx);
            }
            EscapeTarget::ComposeEscape => {
                let draft = self.compose_sheet.read(cx).snapshot(cx);
                self.set_view(ShellView::Inbox, cx);
                if !draft.is_empty() {
                    self.toast_key(ferripost_core::i18n::StringKey::ComposeDraftFiled, cx);
                }
            }
            EscapeTarget::SettingsBack | EscapeTarget::WaitingEscape => {
                self.set_view(ShellView::Inbox, cx);
            }
            EscapeTarget::InboxComposerClose => {
                self.close_inline_reply(true, cx);
            }
            // The open composer handles Esc itself; nothing left to close.
            EscapeTarget::ComposerEscape | EscapeTarget::None => {}
        }
        cx.notify();
    }

    /// Begins a pane drag on a resize handle.
    pub(crate) fn begin_drag(
        &mut self,
        id: PaneId,
        side: crate::chrome::PaneSide,
        x: f32,
        cx: &mut Context<Self>,
    ) {
        let width = {
            let state = self.state.read(cx);
            match id {
                PaneId::List => state.list_width,
                PaneId::Rail => state.rail_width,
            }
        };
        self.drag = Some((id, PaneDrag::begin(id, side, x, width)));
    }

    /// Tracks the pointer while a drag is active (called on the root).
    pub(crate) fn move_drag(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some((id, mut drag)) = self.drag.take() else {
            return;
        };
        let width = crate::chrome::clamp_pane_width(id, drag.update(x));
        self.drag = Some((id, drag));
        self.change(cx, |state| match id {
            PaneId::List => state.list_width = width,
            PaneId::Rail => state.rail_width = width,
        });
    }

    /// Ends a pane drag: commits the width or collapses the column
    /// (`PaneDrag::end`, `COLLAPSE_DRAG` below the minimum). Both outcomes
    /// persist (`ui.paneWidths`, `ui.showList`/`ui.railByView`).
    pub(crate) fn end_drag(&mut self, cx: &mut Context<Self>) {
        let Some((id, drag)) = self.drag.take() else {
            return;
        };
        match drag.end() {
            DragEnd::Commit(width) => {
                let width = crate::chrome::clamp_pane_width(id, width);
                self.change(cx, |state| match id {
                    PaneId::List => state.list_width = width,
                    PaneId::Rail => state.rail_width = width,
                });
                self.persist_pane_widths(cx);
            }
            DragEnd::Collapse { restore_width } => {
                self.change(cx, |state| {
                    state.pinned_panes.retain(|pinned| *pinned != id);
                    match id {
                        PaneId::List => {
                            state.list_open = false;
                            state.list_width = restore_width;
                        }
                        PaneId::Rail => {
                            state.set_rail_open(false);
                            state.rail_width = restore_width;
                        }
                    }
                });
                self.persist_pane_open(id, cx);
                self.persist_pane_widths(cx);
            }
        }
        cx.notify();
    }

    /// Expands a collapsed pane from its strip: the pane opens in the current
    /// view and is PINNED — an explicitly expanded column never auto-collapses
    /// for lack of space.
    pub(crate) fn expand_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.change(cx, |state| {
            match id {
                PaneId::List => state.list_open = true,
                PaneId::Rail => state.set_rail_open(true),
            }
            if !state.pinned_panes.contains(&id) {
                state.pinned_panes.push(id);
            }
        });
        self.persist_pane_open(id, cx);
        cx.notify();
    }

    /// Collapses a pane manually (collapse button, double-click on the
    /// handle, Enter on the focused handle, drag far below the minimum, the
    /// rail header's toggle): the pin is removed and the current view
    /// remembers the closed state.
    pub(crate) fn collapse_pane(&mut self, id: PaneId, cx: &mut Context<Self>) {
        self.change(cx, |state| {
            state.pinned_panes.retain(|pinned| *pinned != id);
            match id {
                PaneId::List => state.list_open = false,
                PaneId::Rail => state.set_rail_open(false),
            }
        });
        self.persist_pane_open(id, cx);
        cx.notify();
    }

    /// Arrow-key resize and Enter-collapse of the focused resize handle.
    pub(crate) fn pane_handle_key(
        &mut self,
        id: PaneId,
        side: crate::chrome::PaneSide,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "left" | "right" => {
                let stored = {
                    let state = self.state.read(cx);
                    match id {
                        PaneId::List => state.list_width,
                        PaneId::Rail => state.rail_width,
                    }
                };
                let width = crate::chrome::clamp_pane_width(
                    id,
                    crate::chrome::key_step_width(side, event.keystroke.key == "right", stored),
                );
                self.change(cx, |state| match id {
                    PaneId::List => state.list_width = width,
                    PaneId::Rail => state.rail_width = width,
                });
                self.persist_pane_widths(cx);
                cx.notify();
            }
            "enter" => self.collapse_pane(id, cx),
            _ => {}
        }
    }

    /// Persists one pane's open state (`ui.showList` / `ui.railByView`).
    fn persist_pane_open(&mut self, id: PaneId, cx: &mut Context<Self>) {
        let (key, value) = {
            let state = self.state.read(cx);
            match id {
                PaneId::List => (
                    "ui.showList",
                    if state.list_open { "1" } else { "0" }.to_owned(),
                ),
                PaneId::Rail => ("ui.railByView", rail_by_view_json(state)),
            }
        };
        self.persist_setting(key, &value, cx);
    }

    /// Persists both pane widths (`ui.paneWidths`).
    pub(crate) fn persist_pane_widths(&mut self, cx: &mut Context<Self>) {
        let value = {
            let state = self.state.read(cx);
            pane_widths_json(state)
        };
        self.persist_setting("ui.paneWidths", &value, cx);
    }

    /// Writes one allowlisted setting through `check_set` — the same gate the
    /// renderer's `settings:set` uses. A failure surfaces as the read-failed
    /// toast; a silently dropped preference would be worse.
    pub(crate) fn persist_setting(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        let key = key.to_owned();
        let value = value.to_owned();
        let result = self.services.db().write(move |tx| {
            ferripost_core::check_set(&key, &value).map_err(|_| rusqlite::Error::InvalidQuery)?;
            ferripost_db::repos::set_setting(tx, &key, &value)
                .map_err(ferripost_db::DbError::into_rusqlite)
        });
        if result.is_err() {
            self.read_failed(cx);
        }
    }
}

impl gpui::Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            // The gate mounts this shell without a window; take the focus on
            // first paint so the key bindings reach the shell's handlers.
            if self.view(cx) == ShellView::Ferris {
                window.focus(&self.ferris_view.read(cx).focus_handle());
            } else if self.view(cx) == ShellView::Compose {
                window.focus(&self.compose_sheet.read(cx).focus_handle());
            } else {
                window.focus(&self.focus);
            }
            self.focused_once = true;
        }
        // Whatever had the keyboard may be gone with this frame, such as a
        // closed dialog. Then the shortcuts of the shell must still work.
        cx.defer_in(window, |shell, window, cx| {
            if !shell.focus.contains_focused(window, cx) {
                window.focus(&shell.focus);
            }
        });
        if !self.inbox_signalled
            && self.state.read(cx).view == ShellView::Inbox
            && !self.shows_onboarding()
        {
            // First usable inbox paint: release the deferred background stages.
            self.inbox_signalled = true;
            self.scheduler.inbox_usable();
        }
        let (palette, view, onboarding, text_scale) = {
            let state = self.state.read(cx);
            crate::corners::apply(state.theme);
            (
                state.theme.palette(state.mode),
                state.view,
                self.shows_onboarding(),
                state.text_scale,
            )
        };
        window.set_rem_size(gpui::px(crate::type_scale::ROOT_FONT_SIZE * text_scale));
        let body = if onboarding {
            div()
                .debug_selector(|| "onboarding".into())
                .size_full()
                .child(self.onboarding.clone())
                .into_any_element()
        } else if view == ShellView::Settings {
            let settings = self.settings.clone();
            div()
                .debug_selector(|| "settings-view".into())
                .size_full()
                .child(settings)
                .into_any_element()
        } else {
            crate::app::shell_panes::render_panes(self, window, cx, palette)
        };
        div()
            .debug_selector(|| "shell-root".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.navigate(event, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::keyboard::ToggleNeedsYou, _, cx| {
                    this.set_view(ShellView::Inbox, cx);
                    this.inbox_list.update(cx, |list, cx| {
                        list.mbox = crate::lists::Mbox::Inbox;
                        list.needs_you_only = !list.needs_you_only;
                        cx.notify();
                    });
                    this.load_mailbox(cx);
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .font_family(crate::type_scale::UI_FONT)
            .fs_md()
            .line_height(gpui::relative(1.5))
            .bg(rgb(palette.app))
            .text_color(rgb(palette.text))
            .child(crate::native_cover::begin(self.overlay_active(cx)))
            .on_action(
                cx.listener(|this, clicked: &crate::reader::MailLinkClicked, _, cx| {
                    this.follow_mail_link(&clicked.0, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                let open = !this.state.read(cx).sidebar_open;
                this.change(cx, |state| state.sidebar_open = open);
                this.sidebar.update(cx, |sidebar, cx| {
                    sidebar.open = open;
                    cx.notify();
                });
                this.top_bar.update(cx, |top_bar, cx| {
                    top_bar.sidebar_open = open;
                    cx.notify();
                });
                this.persist_setting("ui.sidebarOpen", if open { "1" } else { "0" }, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTheme, _, cx| {
                this.settings.update(cx, |settings, cx| {
                    settings.state.theme = settings.state.theme.next();
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &ToggleMode, _, cx| {
                this.settings.update(cx, |settings, cx| {
                    settings.state.color_mode = match settings.state.resolved_mode() {
                        Mode::Dark => crate::settings_ui::ColorMode::Light,
                        Mode::Light => crate::settings_ui::ColorMode::Dark,
                    };
                    cx.notify();
                });
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| {
                let commands = this.palette_commands(cx);
                this.palette
                    .update(cx, |palette, cx| palette.open(commands, window, cx));
                this.change(cx, |state| state.palette_open = true);
            }))
            .on_action(cx.listener(|this, _: &OpenHelp, window, cx| {
                this.open_help(cx);
                if let Some(focus) = this.help.read(cx).focus_handle() {
                    window.focus(&focus);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenOverrideMenu, window, cx| {
                let subject = this
                    .inbox_list
                    .read(cx)
                    .rows
                    .iter()
                    .find(|row| {
                        Some(&row.thread_key) == this.inbox_list.read(cx).selected_key.as_ref()
                    })
                    .map(|row| row.subject.clone())
                    .unwrap_or_default();
                let focus = this.override_menu.update(cx, |menu, cx| {
                    menu.subject = subject;
                    menu.selected = 0;
                    menu.applied = None;
                    menu.closed = false;
                    cx.notify();
                    menu.focus_handle()
                });
                if let Some(focus) = focus {
                    window.focus(&focus);
                }
                this.change(cx, |state| state.override_menu_open = true);
            }))
            .on_action(cx.listener(|this, _: &OpenAddAccount, window, cx| {
                let focus = this.add_account.update(cx, |dialog, cx| {
                    dialog.open(cx);
                    dialog.focus_handle()
                });
                window.focus(&focus);
            }))
            .on_action(cx.listener(|this, _: &OpenReportProblem, window, cx| {
                let focus = this.report_problem.update(cx, |dialog, cx| {
                    dialog.open(cx);
                    dialog.focus_handle()
                });
                window.focus(&focus);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
                this.set_view(ShellView::Settings, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::chrome::top_bar::OpenAiSettings, _, cx| {
                    // The AI status pill opens Ferris settings.
                    this.open_settings_page(crate::settings_ui::rows::SettingsPageId::Ferris, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &SettingsBack, _, cx| {
                this.set_view(ShellView::Inbox, cx);
            }))
            .on_action(cx.listener(|this, _: &NewCompose, _, cx| {
                this.new_compose(cx);
            }))
            .on_action(cx.listener(|this, _: &ReplyMail, _, cx| {
                this.open_inline_reply(crate::composer::ReplyMode::Reply, cx);
            }))
            .on_action(cx.listener(|this, _: &ReplyAllMail, _, cx| {
                this.open_inline_reply(crate::composer::ReplyMode::ReplyAll, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFerrisBar, _, cx| {
                this.focus_ferris_note(cx);
            }))
            .on_action(cx.listener(|this, _: &Dictate, _, cx| {
                this.dictate_mail(cx);
            }))
            .on_action(cx.listener(|this, _: &ForwardMail, _, cx| {
                this.forward_thread(cx);
            }))
            .on_action(cx.listener(|this, _: &ArchiveMail, _, cx| {
                if let Some(key) = this.inbox_selection(cx) {
                    this.archive_thread(&key, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteMail, _, cx| {
                if let Some(key) = this.inbox_selection(cx) {
                    this.delete_thread(&key, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &UndoAction, _, cx| {
                if this.view(cx) == ShellView::Inbox && !this.overlay_active(cx) {
                    this.undo_last(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &GoInbox, _, cx| {
                this.inbox_list.update(cx, |list, _| {
                    list.account_filter.filter = None;
                    list.needs_you_only = false;
                });
                this.show_mailbox(crate::lists::Mbox::Inbox, cx);
            }))
            .on_action(cx.listener(|this, _: &GoWaiting, _, cx| {
                this.set_view(ShellView::Waiting, cx);
            }))
            .on_action(cx.listener(|this, _: &GoTasks, _, cx| {
                this.set_view(ShellView::Tasks, cx);
            }))
            .on_action(cx.listener(|this, _: &GoCalendar, _, cx| {
                this.set_view(ShellView::Calendar, cx);
            }))
            .on_action(cx.listener(|this, _: &GoFerris, _, cx| {
                this.set_view(ShellView::Ferris, cx);
            }))
            .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
                this.escape(cx);
            }))
            .on_action(cx.listener(|this, _: &TextSizeUp, _, cx| {
                this.change(cx, |state| {
                    state.text_scale = (state.text_scale + 0.1).min(2.)
                });
            }))
            .on_action(cx.listener(|this, _: &TextSizeDown, _, cx| {
                this.change(cx, |state| {
                    state.text_scale = (state.text_scale - 0.1).max(0.8)
                });
            }))
            .on_action(cx.listener(|this, _: &TextSizeReset, _, cx| {
                this.change(cx, |state| state.text_scale = 1.);
            }))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if this.drag.is_some() {
                    this.move_drag(event.position.x.into(), cx);
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.end_drag(cx);
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    // Releasing the pointer outside the window still ends the drag.
                    this.end_drag(cx);
                }),
            )
            // The top bar is hidden while onboarding replaces the whole frame.
            .when(!onboarding, |el| el.child(self.top_bar.clone()))
            .child(body)
            .children(crate::app::shell_panes::render_overlays(self, cx, palette))
    }
}
