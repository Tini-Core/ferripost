//! Settings pages with live search, expert mode, deep links and theme previews.
//!
//! Layout: a quiet 248 px page list on the left (back
//! button, title, live search input, 7 page buttons, expert-mode banner) and
//! one scrollable page of grouped rows on the right (`max-width: 760px`,
//! padding `36px 56px 96px`). No cards anywhere — groups are headings, rows
//! are split by hairlines, every row has the same shape.

pub mod accounts_page;
mod address_books;
mod addresses;
mod app_lock;
mod away;
mod caldav;
mod decision_model;
mod encryption;
pub mod events;
pub mod general_page;
mod helpers;
mod invitations;
pub(crate) use accounts_page::{grouped, short_time};
pub use addresses::MailboxChoice;
pub(crate) use caldav::{CalDavInput, CalDavRequest, CalendarTemplate, CalendarsFound};
pub(crate) use events::provider_name;
pub use events::{
    AccountAction, AddressBookView, AiAction, AiProfileView, AwayRequest, CalAccountCardView,
    CalItemView, CalendarAction, DiagnosticsAction, DiagnosticsJob, DraftRulePreview, KeyAction,
    ModelState, OwnPgpKeyView, PeerPgpKeyView, PerformanceView, RuleAction, RuleItemView,
    SearchModelView, SettingsAction, SmimeCertView, StyleAction, TaskModelAssignments,
    TemplateAction, VtodoCalendarChoice, WritingStyleView,
};
pub(crate) use model_panel::{ModelPanel, Outcome};
pub(crate) use providers::ProfileTest;
#[cfg(test)]
pub(crate) use task_models::ModelTask;
mod diagnostics_panel;
pub mod ferris_page;
pub mod mail_calendar_pages;
mod model_panel;
mod nav;
mod network_connections;
pub mod page;
#[cfg(test)]
mod parity_tests;
pub mod privacy_help_pages;
mod providers;
pub mod rows;
mod rules;
pub mod search;
mod signature_editor;
mod signature_own;
#[cfg(test)]
mod signature_tests;
pub mod state;
mod task_models;
mod templates;
pub mod text_field;
mod writing_style;

pub use state::{
    AccountEntry, AwayOffer, ColorMode, ConfirmEvent, Density, FerrisMode, SettingsState,
    SharedOffer, SyncState, TextSize, confirm_after,
};

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Context, FocusHandle, IntoElement, Render, ScrollHandle, Window, actions, canvas, div,
    prelude::*, px, rgb,
};

use encryption::KeyPanel;
use rows::{CONTENT_MAX, PAD_BOTTOM, PAD_TOP, PAD_X, SettingsPageId};
use search::search_settings;
use text_field::TextFieldState;

actions!(ferripost, [SettingsBack, SettingsEsc]);

/// The key context of the settings view: its escape binding only dispatches
/// while focus is inside Settings.
pub const SETTINGS_CONTEXT: &str = "Settings";

/// Which text field in the settings view currently holds keyboard focus.
/// Routes `on_key_down` keystrokes to the right `TextFieldState`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsFocus {
    Search,
    OpenRouterApiKey,
}

/// The settings view: 248 px nav on the left, scrollable content on the right.
pub struct SettingsView {
    pub state: SettingsState,
    pub(crate) calendar_accounts: Vec<(i64, String)>,
    pub(crate) cal_account_cards: Vec<CalAccountCardView>,
    pub(crate) caldav: Option<caldav::Setup>,
    /// Mail accounts that can fill in the form above.
    pub(crate) calendar_templates: Vec<CalendarTemplate>,
    pub(crate) vtodo_calendars: Vec<VtodoCalendarChoice>,
    pub(crate) tasks_sync_calendar: Option<i64>,
    pub(crate) signature_configs: std::collections::HashMap<u64, ferripost_core::SignatureConfig>,
    pub(crate) writing_styles: std::collections::HashMap<u64, WritingStyleView>,
    pub(crate) ai_profiles: Vec<AiProfileView>,
    pub(crate) task_models: TaskModelAssignments,
    pub(crate) search_model: SearchModelView,
    pub(crate) speech_model: ModelState,
    pub(crate) apple_available: bool,
    pub(crate) rules: Vec<RuleItemView>,
    pub(crate) rule_prompt: String,
    pub(crate) rule_prompt_focus: FocusHandle,
    pub(crate) rule_drafting: bool,
    pub(crate) rule_draft: Option<DraftRulePreview>,
    pub(crate) rule_draft_show_json: bool,
    pub(crate) rule_error: Option<String>,
    pub(crate) own_pgp_keys: Vec<OwnPgpKeyView>,
    pub(crate) peer_pgp_keys: Vec<PeerPgpKeyView>,
    pub(crate) smime_certs: Vec<SmimeCertView>,
    pub(crate) keys: KeyPanel,
    pub(crate) network: Vec<ferripost_core::NetworkConnection>,
    pub(crate) performance: PerformanceView,
    pub(crate) benchmark: Option<ferripost_core::Benchmark>,
    pub(crate) diagnostics_job: DiagnosticsJob,
    /// Whether the export measures again first.
    pub(crate) export_with_benchmark: bool,
    /// The account whose name was typed and whether it is saved.
    pub(crate) account_name: Option<AccountNameEdit>,
    pub(crate) templates: templates::TemplatePanel,
    pub(crate) addresses: addresses::AddressPanel,
    away: Option<away::AwayPanel>,
    pub(crate) sig_editing_block: Option<(u64, String)>,
    pub(crate) sig_field_focus: FocusHandle,
    pub(crate) sig_editor: signature_own::SignatureEditorState,
    /// The account whose writing rules were just saved.
    pub(crate) rules_saved: Option<u64>,
    /// What happens after a pause, such as saving a text field.
    pub(crate) timers: std::collections::HashMap<gpui::SharedString, gpui::Task<()>>,
    /// The focus of the fields that lists of accounts and rooms have.
    fields: std::cell::RefCell<std::collections::HashMap<gpui::SharedString, FocusHandle>>,
    pub(crate) reauth_pw_account: Option<u64>,
    pub(crate) reauth_pw_draft: zeroize::Zeroizing<String>,
    pub(crate) reauth_pw_focus: FocusHandle,
    pub(crate) reauth_oauth_account: Option<u64>,
    /// The server is looking at the new password.
    pub(crate) reauth_checking: bool,
    /// Why signing in to this account again did not work.
    pub(crate) reauth_error: Option<(u64, String)>,
    pub(crate) profile_draft: Option<providers::ProfileDraft>,
    pub(crate) models: ModelPanel,
    /// A model id that is being typed, and for which task.
    pub(crate) typed_model: Option<(&'static str, String)>,
    pub(crate) cal_pw_editing: Option<i64>,
    pub(crate) cal_pw_draft: zeroize::Zeroizing<String>,
    pub(crate) cal_pw_focus: FocusHandle,
    pub(crate) cal_remove_armed: Option<i64>,
    /// Waits for the browser to sign in to this calendar account again.
    pub(crate) cal_sign_in: Option<(i64, gpui::Task<()>)>,
    pub(crate) jitsi_focus: FocusHandle,
    pub(crate) rooms_error: bool,
    /// The currently selected page (`setSel`).
    pub page: SettingsPageId,
    /// The live search query; non-empty replaces the page with results.
    pub search: String,
    /// The write-only OpenRouter key field (expert, Ferris page).
    pub api_key: TextFieldState,
    /// `[new, repeat, current]` masked password fields for App Lock.
    pub(crate) lock_fields: [TextFieldState; 3],
    pub(crate) lock_focus: [FocusHandle; 3],
    pub(crate) registry: Option<std::sync::Arc<ferripost_ai::providers::registry::ProfileRegistry>>,
    focus: FocusHandle,
    search_focus: FocusHandle,
    api_key_focus: FocusHandle,
    /// Which text field receives keystrokes.
    pub settings_focus: SettingsFocus,
    scroll: ScrollHandle,
    /// The next frame brings the highlighted row into view.
    scroll_to_row: Rc<Cell<bool>>,
    /// The pending flash-clear timer of the last search jump.
    flash_task: Option<gpui::Task<()>>,
}

impl gpui::EventEmitter<SettingsAction> for SettingsView {}

/// An account name that is being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AccountNameEdit {
    pub account: u64,
    pub text: String,
    pub saved: bool,
}

#[derive(Clone)]
pub(crate) struct ConfigureLock {
    pub enabled: bool,
    pub password: Option<zeroize::Zeroizing<String>>,
    pub current_password: Option<zeroize::Zeroizing<String>>,
    pub minutes: u32,
}
impl gpui::EventEmitter<ConfigureLock> for SettingsView {}

pub(crate) struct DisconnectAccount(pub i64);
impl gpui::EventEmitter<DisconnectAccount> for SettingsView {}

/// How long the deep-link row flashes after a search jump (`settingsFocus`).
pub const FOCUS_FLASH_MS: u64 = 1_600;

impl SettingsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        // Esc clears the focused field first and only propagates to the
        // shell's escape cascade when every field is empty (key bindings
        // dispatch actions before key-down listeners, so the action decides).
        cx.bind_keys([gpui::KeyBinding::new(
            "escape",
            SettingsEsc,
            Some(SETTINGS_CONTEXT),
        )]);
        let state = SettingsState::new();
        Self {
            state,
            calendar_accounts: Vec::new(),
            cal_account_cards: Vec::new(),
            caldav: None,
            calendar_templates: Vec::new(),
            vtodo_calendars: Vec::new(),
            tasks_sync_calendar: None,
            signature_configs: std::collections::HashMap::new(),
            writing_styles: std::collections::HashMap::new(),
            ai_profiles: Vec::new(),
            task_models: TaskModelAssignments::default(),
            search_model: SearchModelView::default(),
            speech_model: ModelState::default(),
            apple_available: false,
            rules: Vec::new(),
            rule_prompt: String::new(),
            rule_prompt_focus: cx.focus_handle(),
            rule_drafting: false,
            rule_draft: None,
            rule_draft_show_json: false,
            rule_error: None,
            own_pgp_keys: Vec::new(),
            peer_pgp_keys: Vec::new(),
            smime_certs: Vec::new(),
            keys: KeyPanel::default(),
            network: Vec::new(),
            performance: PerformanceView::default(),
            benchmark: None,
            diagnostics_job: DiagnosticsJob::None,
            export_with_benchmark: true,
            account_name: None,
            templates: Default::default(),
            addresses: Default::default(),
            away: None,
            sig_editing_block: None,
            sig_field_focus: cx.focus_handle(),
            sig_editor: Default::default(),
            rules_saved: None,
            timers: Default::default(),
            fields: Default::default(),
            reauth_pw_account: None,
            reauth_pw_draft: zeroize::Zeroizing::new(String::new()),
            reauth_pw_focus: cx.focus_handle(),
            reauth_oauth_account: None,
            reauth_checking: false,
            reauth_error: None,
            profile_draft: None,
            models: ModelPanel::default(),
            typed_model: None,
            cal_pw_editing: None,
            cal_pw_draft: zeroize::Zeroizing::new(String::new()),
            cal_pw_focus: cx.focus_handle(),
            cal_remove_armed: None,
            cal_sign_in: None,
            jitsi_focus: cx.focus_handle(),
            rooms_error: false,
            page: SettingsPageId::General,
            search: String::new(),
            api_key: TextFieldState::new("sk-or-v1-…").masked(),
            lock_fields: [
                TextFieldState::new("").masked(),
                TextFieldState::new("").masked(),
                TextFieldState::new("").masked(),
            ],
            lock_focus: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            registry: None,
            focus: cx.focus_handle(),
            search_focus: cx.focus_handle(),
            api_key_focus: cx.focus_handle(),
            settings_focus: SettingsFocus::Search,
            scroll: ScrollHandle::new(),
            scroll_to_row: Rc::default(),
            flash_task: None,
        }
    }

    /// The view's own focus handle (j/k page navigation target).
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Focus the OpenRouter API key field (clicking it routes keystrokes there).
    pub fn focus_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_focus = SettingsFocus::OpenRouterApiKey;
        window.focus(&self.api_key_focus, cx);
        cx.notify();
    }

    /// Focus the search field.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_focus = SettingsFocus::Search;
        window.focus(&self.search_focus, cx);
        cx.notify();
    }

    /// Jump to a search result: switch page, enable expert mode if the row
    /// needs it, clear the query, and set the focus flash (`open`). The
    /// highlight fades after [`FOCUS_FLASH_MS`]. The row moves to the middle.
    pub fn open_entry(&mut self, entry: &'static search::SettingEntry, cx: &mut Context<Self>) {
        if entry.expert && !self.state.expert {
            self.state.expert = true;
        }
        self.clear_sensitive_fields();
        self.page = entry.page;
        self.state.focused_setting = entry.id.to_owned();
        self.search.clear();
        self.scroll_to_row.set(true);
        self.flash_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(FOCUS_FLASH_MS))
                .await;
            let _ = view.update(cx, |view, cx| {
                view.state.focused_setting.clear();
                view.flash_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Comes after the rows, so it knows where the highlighted one is.
    fn follow_row(&self) -> impl IntoElement {
        let scroll = self.scroll.clone();
        let pending = Rc::clone(&self.scroll_to_row);
        canvas(
            move |_, window, cx| {
                let Some(row) = window.take_autoscroll() else {
                    return;
                };
                if !pending.take() {
                    return;
                }
                let offset = scroll.offset().y - (row.center().y - scroll.bounds().center().y);
                let offset = offset.clamp(-scroll.max_offset().y, px(0.));
                window.defer(cx, move |window, _| {
                    scroll.set_offset(gpui::point(px(0.), offset));
                    window.refresh();
                });
            },
            |_, (), _, _| {},
        )
    }

    /// j/k page navigation: step through the 7 pages, clamped at the ends.
    /// Never fires while a text field holds focus (typing wins) or when
    /// single-key shortcuts are off (WCAG 2.1.4).
    pub fn step_page(&mut self, delta: i32, cx: &mut Context<Self>) {
        let index = SettingsPageId::ALL
            .iter()
            .position(|page| *page == self.page)
            .unwrap_or(0);
        let next = (index as i32 + delta).clamp(0, SettingsPageId::ALL.len() as i32 - 1);
        let page = SettingsPageId::ALL[next.max(0) as usize];
        if page != self.page {
            self.set_page(page, cx);
        }
    }

    /// True when any settings text field currently holds keyboard focus.
    fn typing_in_field(window: &Window, cx: &gpui::App) -> bool {
        crate::text_edit::is_typing(window, cx)
    }

    /// Esc cascade for Settings: clear the focused field when it holds text
    /// (consuming the keystroke); with every field empty, propagate to the
    /// shell's escape cascade, which leaves Settings.
    fn escape(&mut self, window: &Window, cx: &mut Context<Self>) {
        let cleared = if self.search_focus.is_focused(window) && !self.search.is_empty() {
            self.search.clear();
            true
        } else if self.api_key_focus.is_focused(window) && !self.api_key.is_empty() {
            self.api_key.clear();
            true
        } else if self.lock_focus[0].is_focused(window) && !self.lock_fields[0].is_empty() {
            self.lock_fields[0].clear();
            true
        } else if self.lock_focus[1].is_focused(window) && !self.lock_fields[1].is_empty() {
            self.lock_fields[1].clear();
            true
        } else if self.page == SettingsPageId::Mail && self.search.is_empty() {
            self.close_template(cx)
        } else {
            false
        };
        if cleared {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    /// The live search results for the current query, if any.
    fn results(&self) -> Option<Vec<&'static search::SettingEntry>> {
        if self.search.is_empty() {
            None
        } else {
            Some(search_settings(&self.search, self.state.language))
        }
    }

    pub(crate) fn clear_sensitive_fields(&mut self) {
        self.caldav = None;
        self.cal_sign_in = None;
        self.api_key.clear();
        for field in &mut self.lock_fields {
            field.clear();
        }
    }

    fn set_page(&mut self, page: SettingsPageId, cx: &mut Context<Self>) {
        self.clear_sensitive_fields();
        self.addresses = Default::default();
        self.page = page;
        self.search.clear();
        self.scroll.set_offset(gpui::Point::default());
        self.state.focused_setting.clear();
        cx.notify();
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.state.palette();
        let results = self.results();

        // The right content column: search results or the current page.
        let inner = match &results {
            Some(results) => self.search_results(results, p, cx),
            None => match self.page {
                SettingsPageId::General => general_page::render(self, p, cx),
                SettingsPageId::Accounts => accounts_page::render(self, p, cx),
                SettingsPageId::Ferris => ferris_page::render(self, p, window, cx),
                SettingsPageId::Mail => mail_calendar_pages::render_mail(self, p, cx),
                SettingsPageId::Calendar => mail_calendar_pages::render_calendar(self, p, cx),
                SettingsPageId::Privacy => privacy_help_pages::render_privacy(self, p, window, cx),
                SettingsPageId::Help => privacy_help_pages::render_help(self, p, cx),
            },
        };
        let content = div()
            .id("settings-main-scroll")
            .debug_selector(|| "settings-main".into())
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(rgb(p.content))
            // Inside a flex column the page would get its height before its
            // text wraps, and the end would be cut off.
            .child(
                div().flex().child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(CONTENT_MAX))
                        .pt(px(PAD_TOP))
                        .px(px(PAD_X))
                        .pb(px(PAD_BOTTOM))
                        .child(inner)
                        .child(self.follow_row())
                        // Covers the line below the last row.
                        .child(
                            div()
                                .w_full()
                                .flex_none()
                                .mt(px(-1.))
                                .h(px(1.))
                                .bg(rgb(p.content)),
                        ),
                ),
            );

        div()
            .debug_selector(|| "settings-view".into())
            .track_focus(&self.focus)
            .key_context(SETTINGS_CONTEXT)
            .size_full()
            .min_h_0()
            .flex()
            .bg(rgb(p.app))
            .text_color(rgb(p.text))
            .on_action(cx.listener(|view, _: &SettingsEsc, window, cx| {
                view.escape(window, cx);
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                // j/k page navigation — only outside any text field, without
                // modifiers, and only when single-key shortcuts are on.
                let stroke = &event.keystroke;
                if stroke.modifiers.modified()
                    || !view.state.single_keys
                    || Self::typing_in_field(window, cx)
                {
                    return;
                }
                match stroke.key.as_str() {
                    "j" => view.step_page(1, cx),
                    "k" => view.step_page(-1, cx),
                    _ => {}
                }
            }))
            .child(self.nav(p, window, cx))
            .child(content)
    }
}

#[cfg(test)]
mod tests;
