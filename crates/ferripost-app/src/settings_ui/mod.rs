//! Settings pages with live search, expert mode, deep links and theme previews.
//!
//! Layout: a quiet 248 px page list on the left (back
//! button, title, live search input, 7 page buttons, expert-mode banner) and
//! one scrollable page of grouped rows on the right (`max-width: 760px`,
//! padding `36px 56px 96px`). No cards anywhere — groups are headings, rows
//! are split by hairlines, every row has the same shape.

pub mod accounts_page;
mod address_books;
mod app_lock;
mod caldav;
mod decision_model;
mod encryption;
pub mod events;
pub mod general_page;
mod helpers;
mod invitations;
pub(crate) use accounts_page::{grouped, short_time};
pub(crate) use caldav::{CalDavInput, CalDavRequest, CalendarTemplate, CalendarsFound};
pub use events::{
    AccountAction, AddressBookView, AiAction, AiProfileView, CalAccountCardView, CalItemView,
    CalendarAction, DiagnosticsAction, DiagnosticsJob, DraftRulePreview, KeyAction, ModelState,
    OwnPgpKeyView, PeerPgpKeyView, PerformanceView, RuleAction, RuleItemView, SearchModelView,
    SettingsAction, SmimeCertView, StyleAction, TaskModelAssignments, VtodoCalendarChoice,
    WritingStyleView,
};
pub(crate) use model_panel::{ModelPanel, Outcome};
pub(crate) use providers::ProfileTest;
#[cfg(test)]
pub(crate) use task_models::ModelTask;
mod diagnostics_panel;
pub mod ferris_page;
pub mod mail_calendar_pages;
mod model_panel;
mod network_connections;
#[cfg(test)]
mod parity_tests;
pub mod privacy_help_pages;
mod providers;
pub mod rows;
mod rules;
pub mod search;
mod signature_editor;
pub mod state;
mod task_models;
pub mod text_field;
mod writing_style;

pub use state::{
    AccountEntry, ColorMode, ConfirmEvent, DISCONNECT_CONFIRM_WINDOW_MS, Density, FerrisMode,
    SettingsState, SyncState, TextSize, confirm_after,
};

use crate::type_scale::TypeScale as _;
use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, FocusHandle, IntoElement, Render, ScrollHandle, SharedString, Window,
    actions, canvas, div, prelude::*, px, rgb,
};

use ferripost_core::i18n::{StringKey, t};

use crate::icons::{IconKind, icon};
use crate::text_edit::TextField;
use crate::theme::Palette;
use crate::ui_kit::Look;

use encryption::KeyPanel;
use rows::{CONTENT_MAX, NAV_WIDTH, PAD_BOTTOM, PAD_TOP, PAD_X, SettingsPageId};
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
    pub(crate) sig_editing_block: Option<(u64, String)>,
    pub(crate) sig_field_focus: FocusHandle,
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
            sig_editing_block: None,
            sig_field_focus: cx.focus_handle(),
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

    /// The focus handle of the OpenRouter API key field.
    pub fn api_key_focus_handle(&self) -> FocusHandle {
        self.api_key_focus.clone()
    }

    /// The view's own focus handle (j/k page navigation target).
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Focus the OpenRouter API key field (clicking it routes keystrokes there).
    pub fn focus_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_focus = SettingsFocus::OpenRouterApiKey;
        window.focus(&self.api_key_focus);
        cx.notify();
    }

    /// Focus the search field.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_focus = SettingsFocus::Search;
        window.focus(&self.search_focus);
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
                let offset = offset.clamp(-scroll.max_offset().height, px(0.));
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
        self.api_key.clear();
        for field in &mut self.lock_fields {
            field.clear();
        }
    }

    fn set_page(&mut self, page: SettingsPageId, cx: &mut Context<Self>) {
        self.clear_sensitive_fields();
        self.page = page;
        self.search.clear();
        self.scroll.set_offset(gpui::Point::default());
        self.state.focused_setting.clear();
        cx.notify();
    }

    /// The left sidebar: back button, title, search input, page buttons,
    /// expert banner.
    fn nav(&self, p: &'static Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.state.language;
        let theme = self.state.theme;
        let look = Look::new(theme, p);
        let control_r = look.control();
        let mut nav = div()
            .debug_selector(|| "settings-nav".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(NAV_WIDTH))
            .h_full()
            .bg(rgb(p.sidebar()))
            .border_r_1()
            .border_color(rgb(p.border))
            .pt(px(14.))
            .px(px(12.))
            .pb(px(12.))
            .child(
                div()
                    .id("settings-back")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .min_h(px(30.))
                    .px(px(8.))
                    .rounded(control_r)
                    .cursor_pointer()
                    .fs_md()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(p.accent))
                    .hover(|el| el.bg(rgb(p.hover)))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(SettingsBack), cx);
                    })
                    .child(icon(IconKind::Back, 16., rgb(p.accent)))
                    .child(t(lang, StringKey::SetBackToMail))
                    .child(div().flex_1())
                    .child(look.kbd("esc")),
            )
            .child(
                div()
                    .mt(px(16.))
                    .mx(px(8.))
                    .mb(px(12.))
                    .fs_xl()
                    .line_height(gpui::relative(1.2))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(t(lang, StringKey::FrameSettings)),
            );
        let searching = self.search_focus.is_focused(window);
        nav = nav.child(
            div()
                .id("settings-search")
                .debug_selector(|| "settings-search-box".into())
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(34.))
                .mb(px(12.))
                .px(px(10.))
                .rounded(control_r)
                .border_1()
                .border_color(rgb(if searching { p.focus } else { p.border_strong }))
                .bg(rgb(p.content))
                .cursor(gpui::CursorStyle::IBeam)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.focus_search(window, cx);
                }))
                .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, _, cx| {
                    // Esc is handled by the SettingsEsc action.
                    if event.keystroke.key == "enter"
                        && let Some(first) = view.results().and_then(|r| r.first().copied())
                    {
                        view.open_entry(first, cx);
                    }
                }))
                .child(icon(IconKind::Search, 16., rgb(p.text3)))
                .child(
                    div().flex_1().min_w_0().fs_md().child(
                        TextField::bound(
                            &self.search_focus,
                            &self.search,
                            p,
                            cx,
                            |view, text, _| {
                                view.search = text.to_owned();
                            },
                        )
                        .placeholder(t(lang, StringKey::SetSearch)),
                    ),
                ),
        );
        // The page buttons stay visible while searching (the results replace
        // the content column, not the navigation).
        let pages = SettingsPageId::ALL.map(|page_id| {
            let selected = self.page == page_id && self.search.is_empty();
            let (text, glyph) = if selected {
                (p.text, p.accent)
            } else {
                (p.text2, p.text3)
            };
            div()
                .id(SharedString::from(
                    format!("nav-{page_id:?}").to_lowercase(),
                ))
                .debug_selector(move || format!("nav-page-{page_id:?}"))
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(32.))
                .px(px(10.))
                .rounded(control_r)
                .fs_md()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(text))
                .cursor_pointer()
                .when(selected, |el| el.bg(rgb(p.selected)))
                .when(!selected, |el| {
                    el.hover(|el| el.bg(rgb(p.hover)).text_color(rgb(p.text)))
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.set_page(page_id, cx);
                }))
                .child(icon(page_id.icon(), 18., rgb(glyph)))
                .child(t(lang, page_id.label()))
        });
        nav = nav.child(div().flex().flex_col().gap(px(2.)).children(pages));
        if self.state.expert {
            nav = nav.child(div().flex_1()).child(
                div()
                    .debug_selector(|| "settings-expert-banner".into())
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .pt(px(12.))
                    .px(px(8.))
                    .pb(px(2.))
                    .border_t_1()
                    .border_color(rgb(p.border))
                    .fs_sm()
                    .line_height(gpui::relative(1.45))
                    .text_color(rgb(p.text2))
                    .child(t(lang, StringKey::SetExpertOnNote))
                    .child(
                        div()
                            .id("expert-turn-off")
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.expert = false;
                                cx.notify();
                            }))
                            .child(rows::link_text(
                                p,
                                t(lang, StringKey::SetTurnOff),
                                false,
                                false,
                            )),
                    ),
            );
        }
        nav.into_any_element()
    }

    /// The search results list (replaces the page while a query is active).
    fn search_results(
        &self,
        results: &[&'static search::SettingEntry],
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.state.language;
        let mut col = div().flex().flex_col().w_full().child(rows::page_head(
            p,
            t(lang, StringKey::SetSearchResults),
            "",
        ));
        if results.is_empty() {
            return col
                .child(rows::note_line(
                    p,
                    t(lang, StringKey::SetSearchNone),
                    rows::NoteTone::Plain,
                ))
                .into_any_element();
        }
        for entry in results {
            let entry = *entry; // &'static SettingEntry, not &&
            col = col.child(
                div()
                    .id(SharedString::from(format!("result-{}", entry.id)))
                    .debug_selector(move || format!("search-result-{}", entry.id))
                    .group("result")
                    .w_full()
                    .py(px(12.))
                    .border_b_1()
                    .border_color(rgb(p.border))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.open_entry(entry, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .fs_base()
                            .line_height(gpui::relative(1.4))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(
                                div()
                                    .group_hover("result", |el| el.text_color(rgb(p.accent)))
                                    .child(t(lang, entry.label)),
                            )
                            .when(entry.expert, |el| el.child(rows::expert_tag(p, lang)))
                            .child(
                                div()
                                    .ml(px(10.))
                                    .fs_sm()
                                    .font_weight(gpui::FontWeight::NORMAL)
                                    .text_color(rgb(p.text3))
                                    .child(t(lang, entry.page.label())),
                            ),
                    )
                    .children(entry.desc.map(|desc| {
                        div()
                            .mt(px(2.))
                            .fs_md()
                            .line_height(gpui::relative(1.45))
                            .text_color(rgb(p.text2))
                            .child(t(lang, desc))
                    })),
            );
        }
        col.into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.state.palette();
        let results = self.results();

        // The right content column: search results or the current page.
        let inner: AnyElement = match &results {
            Some(results) => self.search_results(results, p, cx),
            None => match self.page {
                SettingsPageId::General => general_page::render(self, p, cx),
                SettingsPageId::Accounts => accounts_page::render(self, p, cx),
                SettingsPageId::Ferris => {
                    let api_key_display = self.api_key.display();
                    let api_key_focus = self.api_key_focus.clone();
                    ferris_page::render(self, p, window, cx, &api_key_display, &api_key_focus)
                }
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
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};

    #[gpui::test]
    fn calendar_sign_in_is_opt_in_and_clears_on_navigation(cx: &mut gpui::TestAppContext) {
        let (settings, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
        cx.simulate_resize(gpui::size(px(1350.), px(820.)));
        settings.update(cx, |v, cx| v.set_page(SettingsPageId::Calendar, cx));
        cx.run_until_parked();
        settings.read_with(cx, |v, _| assert!(v.caldav.is_none()));
        let button = cx.debug_bounds("calendar-add").expect("add calendar");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        settings.read_with(cx, |v, _| assert!(v.caldav.is_some()));
        settings.update(cx, |v, cx| v.set_page(SettingsPageId::General, cx));
        settings.read_with(cx, |v, _| assert!(v.caldav.is_none()));
    }

    #[gpui::test]
    fn settings_view_renders_all_seven_pages(cx: &mut gpui::TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            for expert in [false, true] {
                let (view, cx) = cx.add_window_view(|_, cx| {
                    let mut view = SettingsView::new(cx);
                    view.state.theme = theme;
                    view.state.expert = expert;
                    view
                });
                cx.simulate_resize(gpui::size(px(1440.), px(900.)));
                for page in SettingsPageId::ALL {
                    view.update(cx, |view, cx| {
                        view.page = page;
                        view.search.clear();
                        cx.notify();
                    });
                    cx.run_until_parked();
                    assert!(
                        cx.debug_bounds("settings-view").is_some(),
                        "settings view must render {theme:?} expert={expert} page={page:?}"
                    );
                    assert!(
                        cx.debug_bounds("settings-nav").is_some(),
                        "nav must render {theme:?} expert={expert} page={page:?}"
                    );
                    assert!(
                        cx.debug_bounds("settings-main").is_some(),
                        "content must render {theme:?} expert={expert} page={page:?}"
                    );
                }
            }
        }
    }

    #[gpui::test]
    fn theme_picker_renders_all_five_miniatures(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-view").is_some());
        assert_eq!(Theme::ALL.len(), 5);
        let mode_row = cx.debug_bounds("setting-mode").expect("mode row");
        let first = cx
            .debug_bounds("theme-swatch-Ferripost")
            .expect("first theme preview");
        for theme in [
            "theme-swatch-Ferripost",
            "theme-swatch-Paper",
            "theme-swatch-Nord",
            "theme-swatch-Catppuccin",
            "theme-swatch-Contrast",
        ] {
            let swatch = cx.debug_bounds(theme).expect("theme preview");
            assert_eq!(
                swatch.top(),
                first.top(),
                "five previews fit on a single row at full width"
            );
            assert!(
                swatch.bottom() <= mode_row.top(),
                "swatch {theme:?} must stay above the mode row"
            );
        }
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let palette = theme.palette(mode);
                // A miniature needs at least one contrasting pair of roles
                // to be visible; Contrast Light intentionally has app ==
                // content == white, so check text vs content instead.
                assert_ne!(
                    palette.text, palette.content,
                    "{theme:?} {mode:?} miniature needs text/content contrast"
                );
            }
        }
        // Switch to each theme via the state and confirm no panic.
        for theme in Theme::ALL {
            view.update(cx, |view, cx| {
                view.state.theme = theme;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("settings-view").is_some());
        }
    }

    #[gpui::test]
    fn search_filters_results_without_panics(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        // Type a query that matches across pages.
        view.update(cx, |view, cx| {
            view.search = "theme".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-view").is_some());
        // Clear the query: back to the page view.
        view.update(cx, |view, cx| {
            view.search.clear();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-view").is_some());
        // A query with no results renders the empty note.
        view.update(cx, |view, cx| {
            view.search = "zzzznope".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-view").is_some());
        view.update(cx, |view, cx| {
            view.search.clear();
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn expert_mode_toggle_shows_banner(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.state.expert = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("settings-expert-banner").is_some(),
            "expert banner must render when expert mode is on"
        );
        view.update(cx, |view, cx| {
            view.state.expert = false;
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn deep_link_focus_flashes_row(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| SettingsView::new(cx));
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        // Simulate a search jump: set the focused setting and its page.
        view.update(cx, |view, cx| {
            view.page = SettingsPageId::General;
            view.state.focused_setting = "theme".to_owned();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("setting-theme").is_some(),
            "focused row must carry the setting-theme debug selector"
        );
    }

    #[gpui::test]
    fn openrouter_api_key_field_receives_keystrokes_when_focused(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = SettingsView::new(cx);
            // Switch to Ferris page in cloud mode so the key field renders.
            view.page = SettingsPageId::Ferris;
            view.state.ferris_mode = FerrisMode::Cloud;
            view.task_models.draft_profile = "openrouter".to_owned();
            view.state.openrouter_editing = true;
            window.focus(&view.api_key_focus_handle());
            view.settings_focus = SettingsFocus::OpenRouterApiKey;
            view
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("or-key-field").is_some(),
            "key field renders"
        );

        // Type a synthetic key via real keystrokes.
        cx.simulate_keystrokes("s k - o r - v 1 - t e s t - k e y - 1 2 3 4 5");
        view.read_with(cx, |v, _| {
            assert!(
                v.api_key.content().starts_with("sk-or-v1-test-key"),
                "input received keystrokes"
            );
            // The field stays masked: display shows bullets, not the key.
            let display = v.api_key.display();
            assert!(!display.contains("sk-or"), "display must stay masked");
            // Debug must not leak the key.
            let debug = format!("{:?}", v.api_key);
            assert!(!debug.contains("sk-or"), "Debug must redact the key");
        });

        // Backspace removes the last character.
        cx.simulate_keystrokes("backspace backspace backspace backspace backspace");
        view.read_with(cx, |v, _| {
            assert!(
                !v.api_key.content().ends_with("12345"),
                "backspace removed trailing chars"
            );
        });

        // Escape clears the field.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| {
            assert!(v.api_key.is_empty(), "Escape clears the key field");
        });
    }

    #[gpui::test]
    fn jk_page_navigation_steps_through_the_seven_pages(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = SettingsView::new(cx);
            window.focus(&view.focus_handle());
            view
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::General);

        // j/k step through the 7 pages, clamped at both ends.
        cx.simulate_keystrokes("j");
        assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::Accounts);
        cx.simulate_keystrokes("j j j j j j");
        assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::Help);
        cx.simulate_keystrokes("j");
        assert_eq!(
            view.read_with(cx, |v, _| v.page),
            SettingsPageId::Help,
            "clamped at the last page"
        );
        cx.simulate_keystrokes("k");
        assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::Privacy);
        cx.simulate_keystrokes("k k k k k k k");
        assert_eq!(
            view.read_with(cx, |v, _| v.page),
            SettingsPageId::General,
            "clamped at the first page"
        );
    }

    #[gpui::test]
    fn escape_clears_the_search_field_before_cascading(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;
        use std::rc::Rc;
        // Replicate the app-level escape binding so propagation is observable.
        let escapes = Rc::new(RefCell::new(0usize));
        let counted = escapes.clone();
        cx.update(|cx: &mut gpui::App| {
            cx.bind_keys([gpui::KeyBinding::new(
                "escape",
                crate::keyboard::EscapeCascade,
                None,
            )]);
            cx.on_action(move |_: &crate::keyboard::EscapeCascade, _| {
                *counted.borrow_mut() += 1;
            });
        });
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = SettingsView::new(cx);
            view.focus_search(window, cx);
            view
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));
        cx.run_until_parked();

        // While the search field holds focus, j types instead of navigating.
        cx.simulate_keystrokes("j");
        assert_eq!(view.read_with(cx, |v, _| v.page), SettingsPageId::General);
        assert_eq!(view.read_with(cx, |v, _| v.search.clone()), "j");

        // Esc with a non-empty field clears it and keeps the keystroke.
        cx.simulate_keystrokes("escape");
        assert_eq!(view.read_with(cx, |v, _| v.search.clone()), "");
        assert_eq!(
            *escapes.borrow(),
            0,
            "Esc must not reach the shell cascade while the field clears"
        );
        // Esc with an empty field propagates (the shell leaves Settings).
        cx.simulate_keystrokes("escape");
        assert_eq!(*escapes.borrow(), 1, "empty-field Esc propagates");
    }

    /// Cross-check: every entry in SETTINGS_INDEX must have a rendered row
    /// on its page. An orphaned index entry (or a missing row) fails the test.
    #[gpui::test]
    fn settings_index_matches_rendered_rows(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let mut view = SettingsView::new(cx);
            view.state.expert = true;
            view.state.accounts.push(AccountEntry {
                id: 1,
                name: "Test".into(),
                email: "fixture@example.invalid".into(),
                color: 0x123456,
                sync_state: SyncState::Synced,
                error: None,
                message_count: 2,
                signature: String::new(),
                sync_days: None,
                oauth: false,
            });
            view.state.block_images = true;
            view.state.verified_only = true;
            view.state.app_lock = true;
            view.state.followups = true;
            view.state.ferris_mode = FerrisMode::Cloud;
            view.task_models.draft_profile = "openrouter".to_owned();
            view.state.openrouter_editing = true;
            view.state.tasks_auto = true;
            view.state.draft_calendar = true;
            view.calendar_accounts.push((1, "Work".into()));
            view.vtodo_calendars.push(VtodoCalendarChoice {
                id: 1,
                label: "Tasks".into(),
            });
            view.own_pgp_keys.push(OwnPgpKeyView {
                fingerprint: "0123456789ABCDEF".into(),
                account_id: Some(1),
                backed_up: false,
                expires: None,
                expired: false,
                has_pq: false,
                imported: true,
            });
            view
        });
        cx.simulate_resize(gpui::size(px(1440.), px(900.)));

        let mut missing: Vec<String> = Vec::new();
        for page in SettingsPageId::ALL {
            view.update(cx, |v, cx| {
                v.page = page;
                v.search.clear();
                cx.notify();
            });
            cx.run_until_parked();
            let expected: Vec<&str> = search::SETTINGS_INDEX
                .iter()
                .filter(|e| e.page == page)
                .map(|e| e.id)
                .collect();
            assert!(!expected.is_empty(), "page {page:?} has indexed rows");
            for id in &expected {
                let selector: &'static str = Box::leak(format!("setting-{id}").into_boxed_str());
                if cx.debug_bounds(selector).is_none() {
                    missing.push(format!("{id} (page {page:?})"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "SETTINGS_INDEX entries with no rendered row: {:?}",
            missing
        );
    }
}
