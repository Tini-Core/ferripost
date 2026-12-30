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

use std::sync::Arc;

use ferripost_core::Language;
use ferripost_db::DbError;
use ferripost_db::repos::{AccountRecord, SenderAddress};
use gpui::{App, Context, Entity, FocusHandle, Window, actions, div, prelude::*, rgb};

use crate::app::services::LiveAppServices;
use crate::app::startup::StartupBackgroundScheduler;
use crate::calendar_ui::{CalendarSheet, CalendarSidebar, RailAgenda};
use crate::chrome::{CommandBar, Sidebar, ToastQueue, TopBar};
use crate::composer::{ComposeSheet, Composer as _};
use crate::keyboard::Overlay;
use crate::lists::{InboxList, TasksList, WaitingList};
use crate::overlays::{
    FolderMenu, HelpOverlay, OverrideMenu, PaperPalette, TemplateMenu, TimeMenu, UnsubscribeDialog,
};
use crate::reader::{EmailSheet, FerrisRail, TaskSheet, WaitingSheet};
use crate::settings_ui::SettingsView;
use crate::theme::{Mode, Theme};
use crate::type_scale::TypeScale as _;
use crate::views::{
    AddAccountDialog, FerrisConversationsPane, FerrisView, OnboardingWizard, ReportProblemDialog,
    UpdateNoticeBanner,
};

mod actions;
mod escape;
mod panes;
mod start;

use actions::with_actions;
pub(crate) use panes::Panes;

actions!(ferripost, [ToggleSidebar, NextTheme, ToggleMode]);

pub const SIDEBAR: f32 = 208.;
pub const CENTER: f32 = 520.;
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
    pub overlay: Option<Overlay>,
    pub panes: Panes,
    pub text_scale: f32,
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
    /// The addresses the user writes from besides those of the accounts.
    pub(crate) sender_addresses: Vec<SenderAddress>,
    pub(crate) mailbox: crate::app::mailbox::Mailbox,
    pub(crate) paint_watch: crate::app::performance::PaintWatch,
    pub(crate) reading: crate::app::open_thread::Reading,
    pub(crate) previews: crate::app::previews::Previews,
    pub(crate) calendar: crate::app::calendar::CalendarDesk,
    pub(crate) assistant: crate::app::ai_health::Assistant,
    pub(crate) dictation: crate::app::dictation::Dictation,
    pub(crate) rail: crate::app::rail_wire::Rail,
    pub(crate) toasts: ToastQueue,
    /// The accounts whose rejected sign-in the user was told about.
    pub(crate) sign_ins_told: Vec<i64>,
    /// Keyboard focus for pane resizing and collapse.
    pub(crate) list_handle_focus: FocusHandle,
    pub(crate) rail_handle_focus: FocusHandle,
    /// The toast expiry/countdown ticker (rail_wire).
    pub(crate) toast_task: Option<gpui::Task<()>>,
    /// Mails sent in this session, the latest first.
    pub(crate) outgoing: Vec<crate::app::sending::OutgoingMail>,
    pub(crate) drafts: crate::app::drafts::Drafts,
    pub(crate) dropped_changes: crate::app::dropped_changes::DroppedChanges,
    pub(crate) encryption_planning: crate::app::recipients::EncryptionPlanning,
    focused_once: bool,
    inbox_signalled: bool,
    // Chrome.
    pub(crate) top_bar: Entity<TopBar>,
    pub(crate) sidebar: Entity<Sidebar>,
    pub(crate) command_bar: Entity<CommandBar>,
    // Left pane.
    pub(crate) sidebar_task: Option<gpui::Task<()>>,
    pub(crate) oauth_task: Option<gpui::Task<()>>,
    pub(crate) event_task: Option<gpui::Task<()>>,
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
    pub(crate) time_menu: Entity<TimeMenu>,
    pub(crate) time_question: Option<crate::app::ask_time::TimeQuestion>,
    pub(crate) template_menu: Entity<TemplateMenu>,
    pub(crate) template_question: Option<crate::app::templates::TemplateQuestion>,
    pub(crate) folder_menu: Entity<FolderMenu>,
    pub(crate) folder_question: Option<crate::app::move_mail::FolderQuestion>,
    pub(crate) unsubscribe: Entity<UnsubscribeDialog>,
    pub(crate) add_account: Entity<AddAccountDialog>,
    pub(crate) report_problem: Entity<ReportProblemDialog>,
    pub(crate) update_banner: Entity<UpdateNoticeBanner>,
    pub(crate) onboarding: Entity<OnboardingWizard>,
}

impl Shell {
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The current top-level view. Exercised by the integration tests and
    /// the menu wiring.
    pub fn view(&self, cx: &App) -> ShellView {
        self.state.read(cx).view
    }

    /// Shows one overlay in place of the last one, or none.
    pub(crate) fn show_overlay(&mut self, overlay: Option<Overlay>, cx: &mut Context<Self>) {
        let last = self.state.read(cx).overlay;
        if last == Some(Overlay::Palette) && overlay != last {
            // Nobody would see the text of a dictation there.
            self.cancel_dictation(cx);
        }
        self.change(cx, |state| state.overlay = overlay);
    }

    /// Whether a dialog, the palette or the like lies over the whole window.
    pub fn overlay_active(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        state.overlay.is_some()
            || self.add_account.read(cx).is_open()
            || self.report_problem.read(cx).is_open()
    }

    /// True when the onboarding wizard replaces the panes (live shell with
    /// no account yet).
    pub fn shows_onboarding(&self) -> bool {
        self.show_onboarding
    }

    /// The window was closed, and the app goes on without it. Everything stays
    /// as it is for the next window, except what must not go on unseen.
    pub(crate) fn window_closed(&mut self, cx: &mut Context<Self>) {
        self.cancel_dictation(cx);
        self.previews.close();
        self.settings
            .update(cx, |settings, _| settings.clear_sensitive_fields());
        self.save_drafts(cx);
        // The next window has to give the keyboard to the view again.
        self.focused_once = false;
    }

    pub(crate) fn change(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut AppState)) {
        self.state.update(cx, |state, cx| {
            f(state);
            cx.notify();
        });
    }

    /// Opens the sidebar or folds it to its icons.
    fn show_sidebar(&mut self, open: bool, cx: &mut Context<Self>) {
        self.change(cx, |state| state.sidebar_open = open);
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.open = open;
            cx.notify();
        });
        self.top_bar.update(cx, |top_bar, cx| {
            top_bar.sidebar_open = open;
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
                let state = shell.calendar.view.clone();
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
        // Leaving the composer autosaves the active draft.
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

    /// Writes one allowlisted setting through `check_set` — the same gate the
    /// renderer's `settings:set` uses. A failure surfaces as the read-failed
    /// toast; a silently dropped preference would be worse.
    pub(crate) fn persist_setting(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        let key = key.to_owned();
        let value = value.to_owned();
        let result = self.services.db().write(move |tx| {
            ferripost_core::check_set(&key, &value)
                .map_err(|_| DbError::InvalidInput("setting"))?;
            ferripost_db::repos::set_setting(tx, &key, &value)
        });
        if result.is_err() {
            self.save_failed(cx);
        }
    }
}

impl gpui::Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            // The gate mounts this shell without a window; take the focus on
            // first paint so the key bindings reach the shell's handlers.
            if self.view(cx) == ShellView::Ferris {
                window.focus(&self.ferris_view.read(cx).focus_handle(), cx);
            } else if self.view(cx) == ShellView::Compose {
                window.focus(&self.compose_sheet.read(cx).focus_handle(), cx);
            } else {
                window.focus(&self.focus, cx);
            }
            self.focused_once = true;
        }
        self.follow_time_menu(window, cx);
        self.follow_folder_menu(window, cx);
        self.follow_template_menu(window, cx);
        // Whatever had the keyboard may be gone with this frame, such as a
        // closed dialog. Then the shortcuts of the shell must still work.
        cx.defer_in(window, |shell, window, cx| {
            if !shell.focus.contains_focused(window, cx) {
                window.focus(&shell.focus, cx);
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
        let root = div()
            .debug_selector(|| "shell-root".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .font_family(crate::type_scale::UI_FONT)
            .fs_md()
            .line_height(gpui::relative(1.5))
            .bg(rgb(palette.app))
            .text_color(rgb(palette.text))
            .child(crate::native_cover::begin(self.overlay_active(cx)))
            // The top bar is hidden while onboarding replaces the whole frame.
            .when(!onboarding, |el| el.child(self.top_bar.clone()))
            .child(body)
            .children(crate::app::shell_panes::render_overlays(self, cx, palette))
            .children(self.paint_watch.marker());
        with_actions(root, cx)
    }
}
