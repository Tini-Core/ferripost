//! FROM picker with autopilot: every address the user may write from.
//!
//! New messages silently follow the mailbox last used for the first recipient
//! (contact history). When the autopilot changes the visible FROM account, an
//! accent note appears for ~4 s; a manual choice wins and suppresses it.
//! Each entry shows the account's color swatch and its `1..9` hotkey;
//! ArrowUp/ArrowDown move the active entry, Enter selects, Escape closes.

use crate::one_line::one_line;
use crate::type_scale::TypeScale as _;
use ferripost_core::i18n::StringKey;
use gpui::{Context, FocusHandle, Window, actions, div, hsla, prelude::*, px, rgb};

use super::ComposerEnv;

/// Visibility duration of the autopilot note (~4 s per Design 3a).
pub const FROM_AUTOPILOT_NOTE_MS: u64 = 4000;

/// How many accounts get a `1..9` hotkey (port of `ACCOUNT_HOTKEY_LIMIT`).
pub const ACCOUNT_HOTKEY_LIMIT: usize = 9;

/// The hotkey label for an account index (`1`..`9`), like
/// `accountHotkeyForIndex`.
pub fn account_hotkey_for_index(index: usize) -> Option<char> {
    (index < ACCOUNT_HOTKEY_LIMIT).then(|| char::from(b'1' + index as u8))
}

/// One address the user may write from. An account with several has an entry
/// for each, its own address first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountSummary {
    pub id: i64,
    pub name: String,
    pub email: String,
}

/// Hues that stay clear and calm at swatch lightness (same family as the
/// reader's avatar hues, so an account keeps its color everywhere).
const SWATCH_HUES: [u32; 12] = [212, 236, 262, 290, 322, 350, 8, 24, 160, 184, 140, 200];

/// A stable swatch color per account, derived from the account id so the
/// same account keeps the same color dot across the picker, the mailbox
/// filter and the account settings (the renderer stores an explicit hex
/// color; the native port derives one deterministically instead).
pub fn account_swatch_color(account_id: i64, p: &crate::theme::Palette) -> gpui::Hsla {
    if account_id == 0 {
        return gpui::rgb(p.accent).into();
    }
    let hue = SWATCH_HUES[(account_id.unsigned_abs() as usize) % SWATCH_HUES.len()];
    hsla(hue as f32 / 360.0, 0.52, 0.45, 1.0)
}

/// The autopilot's decision (port of `AutoSwitchPlan`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AutoSwitchPlan {
    pub account_id: i64,
    /// Only show the note if the visibly selected account really changes.
    pub show_note: bool,
}

/// Port of `planAutoSwitch`: a manual choice wins; orphaned recommendations
/// (unknown account IDs) are ignored.
pub fn plan_auto_switch(
    preferred_account_id: Option<i64>,
    current_account_id: Option<i64>,
    manually_selected: bool,
    account_ids: &[i64],
) -> Option<AutoSwitchPlan> {
    if manually_selected {
        return None;
    }
    let preferred = preferred_account_id?;
    if !account_ids.contains(&preferred) {
        return None;
    }
    Some(AutoSwitchPlan {
        account_id: preferred,
        show_note: Some(preferred) != current_account_id,
    })
}

actions!(ferripost, [FromPickerToggle, FromPickerClose]);

/// The FROM picker of the composer: swatch · account name · email · hotkey
/// chip, ✓ on the active entry, plus the autopilot note. `1..9` select the
/// matching account directly, ArrowUp/ArrowDown move the active entry, Enter
/// selects it and Escape closes the menu.
pub struct FromAccountPicker {
    pub(crate) env: ComposerEnv,
    focus: FocusHandle,
    accounts: Vec<AccountSummary>,
    /// The chosen entry. Without one the first is shown.
    selected: Option<AccountSummary>,
    manually_selected: bool,
    /// The address the mail was written as, when it is no longer set up. It is
    /// empty when only the account is known to be gone.
    missing: Option<String>,
    open: bool,
    align_left: bool,
    /// Keyboard-active entry while the menu is open (arrow navigation).
    active_index: usize,
}

impl FromAccountPicker {
    pub fn new(env: ComposerEnv, accounts: Vec<AccountSummary>, cx: &mut Context<Self>) -> Self {
        Self {
            env,
            focus: cx.focus_handle(),
            accounts,
            selected: None,
            manually_selected: false,
            missing: None,
            open: false,
            align_left: false,
            active_index: 0,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn set_accounts(&mut self, accounts: Vec<AccountSummary>, cx: &mut Context<Self>) {
        let shown = self.selected_account().cloned();
        self.accounts = accounts;
        let back = self.missing.as_ref().and_then(|missing| {
            let mut entries = self.accounts.iter();
            entries.find(|a| a.email.eq_ignore_ascii_case(missing))
        });
        if let Some(entry) = back.cloned() {
            self.choose(entry, cx);
        } else if let Some(shown) = shown {
            match self.entry(shown.id, &shown.email) {
                Some(entry) => self.selected = Some(entry),
                None => {
                    let missing = self.missing.take().unwrap_or(shown.email);
                    self.replace_missing(shown.id, missing, cx);
                }
            }
        }
        self.active_index = self.active_index.min(self.accounts.len().saturating_sub(1));
        cx.notify();
    }

    pub fn accounts(&self) -> &[AccountSummary] {
        &self.accounts
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The keyboard-active entry while the menu is open.
    pub fn active_index(&self) -> usize {
        self.active_index
    }

    /// The effectively displayed account (explicit selection or the first).
    pub fn selected_account(&self) -> Option<&AccountSummary> {
        self.selected.as_ref().or_else(|| self.accounts.first())
    }

    /// The address the mail was written as, when another one took its place
    /// without the user choosing it.
    pub fn missing_sender(&self) -> Option<&str> {
        self.missing.as_deref()
    }

    pub fn selected_id(&self) -> Option<i64> {
        self.selected_account().map(|a| a.id)
    }

    /// The entry of the account's own address.
    fn main_address(&self, account_id: i64) -> Option<AccountSummary> {
        self.accounts.iter().find(|a| a.id == account_id).cloned()
    }

    /// A manual choice wins.
    fn choose(&mut self, entry: AccountSummary, cx: &mut Context<Self>) {
        self.selected = Some(entry);
        self.manually_selected = true;
        self.missing = None;
        self.open = false;
        cx.notify();
    }

    /// Writes as the account's own address.
    pub fn select(&mut self, account_id: i64, cx: &mut Context<Self>) {
        self.select_sender(account_id, None, cx);
    }

    /// Writes as `email`, or as the account's own address without one. When
    /// that is not set up, another address is shown and
    /// [`Self::missing_sender`] says so.
    pub fn select_sender(&mut self, account_id: i64, email: Option<&str>, cx: &mut Context<Self>) {
        let entry = match email {
            None => self.main_address(account_id),
            Some(email) => self.entry(account_id, email),
        };
        match entry {
            Some(entry) => self.choose(entry, cx),
            None => self.replace_missing(account_id, email.unwrap_or_default().to_owned(), cx),
        }
    }

    fn entry(&self, account_id: i64, email: &str) -> Option<AccountSummary> {
        let mut entries = self.accounts.iter().filter(|a| a.id == account_id);
        entries
            .find(|a| a.email.eq_ignore_ascii_case(email))
            .cloned()
    }

    fn replace_missing(&mut self, account_id: i64, missing: String, cx: &mut Context<Self>) {
        self.selected = self.main_address(account_id);
        self.manually_selected = true;
        self.missing = Some(missing);
        self.open = false;
        cx.notify();
    }

    pub fn toggle_open(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        if self.open {
            // Start arrow navigation on the selected entry.
            self.active_index = self
                .accounts
                .iter()
                .position(|a| Some(a) == self.selected_account())
                .unwrap_or(0);
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    /// Moves the keyboard-active entry (ArrowUp/ArrowDown), wrapping around.
    pub fn move_active(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.accounts.is_empty() {
            return;
        }
        let len = self.accounts.len() as isize;
        self.active_index = ((self.active_index as isize + delta).rem_euclid(len)) as usize;
        cx.notify();
    }

    /// Selects the keyboard-active entry (Enter).
    pub fn select_active(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.accounts.get(self.active_index).cloned() {
            self.choose(entry, cx);
        }
    }

    /// Applies one key press while the menu is open. Returns `true` when the
    /// key was consumed: `1..9` hotkeys select directly, ArrowUp/ArrowDown
    /// move the active entry, Enter selects it, Escape closes the menu.
    pub fn handle_key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if !self.open {
            return false;
        }
        let key = &event.keystroke;
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return false;
        }
        // `1..9` hotkeys pick the matching account directly.
        if key.modifiers.shift {
            return false;
        }
        if key.key.len() == 1 {
            let c = key.key.chars().next().unwrap_or('\0');
            if c.is_ascii_digit() && c != '0' {
                let index = (c as usize) - ('1' as usize);
                if let Some(entry) = self.accounts.get(index).cloned() {
                    self.choose(entry, cx);
                }
                return true;
            }
        }
        match key.key.as_str() {
            "up" => {
                self.move_active(-1, cx);
                true
            }
            "down" => {
                self.move_active(1, cx);
                true
            }
            "enter" => {
                self.select_active(cx);
                true
            }
            "escape" => {
                self.close(cx);
                true
            }
            _ => false,
        }
    }

    /// Applies the contact-history recommendation. Returns true when the
    /// visible account changed (the caller shows the note for
    /// [`FROM_AUTOPILOT_NOTE_MS`]).
    pub fn apply_autopilot(
        &mut self,
        preferred_account_id: Option<i64>,
        cx: &mut Context<Self>,
    ) -> bool {
        // An account named by its history doesn't say which of its addresses.
        if preferred_account_id == self.selected_id() {
            return false;
        }
        let account_ids: Vec<i64> = self.accounts.iter().map(|a| a.id).collect();
        let plan = plan_auto_switch(
            preferred_account_id,
            self.selected_id(),
            self.manually_selected,
            &account_ids,
        );
        let Some(plan) = plan else {
            return false;
        };
        self.selected = self.main_address(plan.account_id);
        cx.notify();
        plan.show_note
    }

    /// Lets the history choose again, for the next mail. That one starts with
    /// the account's own address: another one is only used on purpose.
    pub fn forget_manual_choice(&mut self) {
        self.manually_selected = false;
        self.missing = None;
        let main = self.selected.as_ref().map(|entry| entry.id);
        self.selected = main.and_then(|id| self.main_address(id));
    }

    /// Opens the menu below the left edge.
    pub(crate) fn align_left(mut self) -> Self {
        self.align_left = true;
        self
    }
}

impl gpui::Render for FromAccountPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let selected = self.selected_account().cloned();
        let selectable = self.accounts.len() > 1;
        let open = self.open && selectable;
        let swatch = selected
            .as_ref()
            .map(|a| account_swatch_color(a.id, p))
            .unwrap_or_else(|| rgb(p.border).into());
        // The address stays readable when the name is long.
        let (name, email) = match selected {
            Some(entry) => (entry.name, format!("· {}", entry.email)),
            None => (
                self.env.t(StringKey::MailboxFilterNone).to_owned(),
                String::new(),
            ),
        };
        div()
            .debug_selector(|| "from-picker".into())
            .track_focus(&self.focus)
            .relative()
            .flex_none()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if this.handle_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &FromPickerToggle, _, cx| {
                this.toggle_open(cx);
            }))
            .on_action(cx.listener(|this, _: &FromPickerClose, _, cx| {
                this.close(cx);
            }))
            .child(
                div()
                    .debug_selector(|| "from-picker-trigger".into())
                    .id("from-picker-trigger")
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(28.))
                    .max_w(px(320.))
                    .px(px(8.))
                    .rounded(look.control())
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(if open { p.selected } else { p.content }))
                    .when(!selectable, |el| el.opacity(0.72))
                    .when(selectable, |el| {
                        el.cursor_pointer()
                            .hover(|el| el.bg(rgb(p.selected)))
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                                window.focus(&this.focus, cx);
                                this.toggle_open(cx);
                            }))
                    })
                    .child(
                        div()
                            .debug_selector(|| "from-picker-swatch".into())
                            .flex_none()
                            .size(px(12.))
                            .rounded(look.small())
                            .bg(swatch),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .gap(px(4.))
                            .fs_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(div().min_w(px(24.)).child(one_line(name)))
                            .child(div().flex_none().max_w(px(230.)).child(one_line(email))),
                    )
                    .child(crate::icons::icon(
                        crate::icons::IconKind::Down,
                        12.,
                        rgb(p.text2),
                    )),
            )
            .when(open, |el| {
                el.child(gpui::deferred(self.render_menu(cx)).with_priority(1))
            })
    }
}

impl FromAccountPicker {
    fn render_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = self.env.look();
        let p = look.palette;
        let selected = self.selected_account();
        let last = self.accounts.len().saturating_sub(1);
        let entries = self.accounts.iter().enumerate().map(|(index, account)| {
            let id = account.id;
            let checked = Some(account) == selected;
            let entry = account.clone();
            let hotkey = account_hotkey_for_index(index);
            div()
                .debug_selector(|| "from-picker-entry".into())
                .id(("from-picker-entry", index))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_h(px(44.))
                .px(px(9.))
                .py(px(7.))
                .when(index != last, |el| {
                    el.border_b_1().border_color(rgb(p.border))
                })
                .bg(rgb(if index == self.active_index {
                    p.selected
                } else if checked {
                    p.pane
                } else {
                    p.content
                }))
                .hover(|el| el.bg(rgb(p.selected)))
                .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                    this.choose(entry.clone(), cx);
                }))
                .child(
                    div()
                        .debug_selector(|| "from-picker-entry-swatch".into())
                        .flex_none()
                        .size(px(12.))
                        .rounded(look.small())
                        .bg(account_swatch_color(id, p)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .fs_xs()
                        .child(
                            div()
                                .min_w_0()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(one_line(account.name.clone())),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .text_color(rgb(p.text2))
                                .child(one_line(account.email.clone())),
                        ),
                )
                .when(checked, |el| {
                    el.child(crate::icons::icon(
                        crate::icons::IconKind::Check,
                        14.,
                        rgb(p.accent),
                    ))
                })
                .when_some(hotkey.filter(|_| !checked), |el, hotkey| {
                    el.child(
                        look.kbd(hotkey.to_string())
                            .debug_selector(|| "from-picker-hotkey".into()),
                    )
                })
        });
        div()
            .absolute()
            .top_full()
            .map(|el| {
                if self.align_left {
                    el.left_0()
                } else {
                    el.right_0()
                }
            })
            .mt(px(4.))
            .w(px(292.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(
                look.popup()
                    .debug_selector(|| "from-picker-menu".into())
                    .children(entries),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;
    use gpui::TestAppContext;

    fn accounts() -> Vec<AccountSummary> {
        vec![
            AccountSummary {
                id: 1,
                name: "Privat".to_owned(),
                email: "ferris@ferripost.example".to_owned(),
            },
            AccountSummary {
                id: 2,
                name: "Studio".to_owned(),
                email: "studio@ferripost.example".to_owned(),
            },
        ]
    }

    #[test]
    fn autopilot_follows_history_unless_manual() {
        let ids = [1, 2];
        // No history: no switch.
        assert_eq!(plan_auto_switch(None, Some(1), false, &ids), None);
        // Manual choice wins.
        assert_eq!(plan_auto_switch(Some(2), Some(1), true, &ids), None);
        // Orphaned recommendation is ignored.
        assert_eq!(plan_auto_switch(Some(99), Some(1), false, &ids), None);
        // History switches and shows the note when the visible account changes.
        assert_eq!(
            plan_auto_switch(Some(2), Some(1), false, &ids),
            Some(AutoSwitchPlan {
                account_id: 2,
                show_note: true
            })
        );
        // Same account: switch without a note.
        assert_eq!(
            plan_auto_switch(Some(1), Some(1), false, &ids),
            Some(AutoSwitchPlan {
                account_id: 1,
                show_note: false
            })
        );
    }

    #[gpui::test]
    fn from_picker_renders_and_autopilot_switches_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::De);
            let (view, cx) =
                cx.add_window_view(|_, cx| FromAccountPicker::new(env, accounts(), cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("from-picker-trigger").is_some());
            view.read_with(cx, |picker, _| {
                assert_eq!(picker.selected_id(), Some(1));
            });

            // The autopilot switches to the history account and says so.
            view.update(cx, |picker, cx| {
                assert!(picker.apply_autopilot(Some(2), cx));
            });
            cx.run_until_parked();
            view.read_with(cx, |picker, _| {
                assert_eq!(picker.selected_id(), Some(2));
                assert!(!picker.manually_selected);
            });

            // A manual choice wins.
            view.update(cx, |picker, cx| {
                picker.toggle_open(cx);
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("from-picker-menu").is_some());
            view.update(cx, |picker, cx| {
                picker.select(1, cx);
                assert!(!picker.apply_autopilot(Some(2), cx));
            });
            cx.run_until_parked();
            view.read_with(cx, |picker, _| {
                assert_eq!(picker.selected_id(), Some(1));
                assert!(!picker.is_open());
            });
        }
    }

    #[test]
    fn hotkey_labels_match_the_renderer() {
        assert_eq!(account_hotkey_for_index(0), Some('1'));
        assert_eq!(account_hotkey_for_index(8), Some('9'));
        assert_eq!(account_hotkey_for_index(9), None);
        assert_eq!(ACCOUNT_HOTKEY_LIMIT, 9);
    }

    fn key_event(key: &str) -> gpui::KeyDownEvent {
        gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: key.to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[gpui::test]
    fn from_picker_hotkeys_and_arrow_navigation(cx: &mut TestAppContext) {
        let env = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let (view, cx) = cx.add_window_view(|_, cx| FromAccountPicker::new(env, accounts(), cx));
        cx.run_until_parked();

        // Closed: keys are not consumed.
        view.update(cx, |picker, cx| {
            assert!(!picker.handle_key(&key_event("1"), cx));
            assert!(!picker.handle_key(&key_event("down"), cx));
        });

        // Open: `2` selects the second account directly.
        view.update(cx, |picker, cx| {
            picker.toggle_open(cx);
            assert!(picker.is_open());
            assert!(picker.handle_key(&key_event("2"), cx));
        });
        view.read_with(cx, |picker, _| {
            assert_eq!(picker.selected_id(), Some(2));
            assert!(!picker.is_open());
            assert!(picker.manually_selected);
        });

        // Arrow navigation wraps and Enter selects the active entry.
        view.update(cx, |picker, cx| {
            picker.toggle_open(cx);
            // toggle_open starts on the selected entry (index 1).
            assert_eq!(picker.active_index(), 1);
            assert!(picker.handle_key(&key_event("down"), cx));
            // Wraps to index 0.
            assert_eq!(picker.active_index(), 0);
            assert!(picker.handle_key(&key_event("up"), cx));
            // Wraps back to index 1.
            assert_eq!(picker.active_index(), 1);
            assert!(picker.handle_key(&key_event("up"), cx));
            assert_eq!(picker.active_index(), 0);
            assert!(picker.handle_key(&key_event("enter"), cx));
        });
        view.read_with(cx, |picker, _| {
            assert_eq!(picker.selected_id(), Some(1));
            assert!(!picker.is_open());
        });

        // Escape closes without selecting.
        view.update(cx, |picker, cx| {
            picker.toggle_open(cx);
            assert!(picker.handle_key(&key_event("escape"), cx));
            assert!(!picker.is_open());
        });

        // Color swatches render per account.
        view.update(cx, |picker, cx| picker.toggle_open(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("from-picker-entry-swatch").is_some());
        assert!(cx.debug_bounds("from-picker-hotkey").is_some());
    }
}
