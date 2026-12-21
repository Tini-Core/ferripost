//! FROM account picker with autopilot.
//!
//! New messages silently follow the mailbox last used for the first recipient
//! (contact history). When the autopilot changes the visible FROM account, an
//! accent note appears for ~4 s; a manual choice wins and suppresses it.
//! Each entry shows the account's color swatch and its `1..9` hotkey;
//! ArrowUp/ArrowDown move the active entry, Enter selects, Escape closes.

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

/// One selectable sender account (native mirror of `AccountSummary`).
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
    selected: Option<i64>,
    manually_selected: bool,
    open: bool,
    autopilot_note: bool,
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
            open: false,
            autopilot_note: false,
            active_index: 0,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn set_accounts(&mut self, accounts: Vec<AccountSummary>, cx: &mut Context<Self>) {
        self.accounts = accounts;
        if self.selected_account().is_none() {
            self.selected = None;
            self.manually_selected = false;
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

    pub fn autopilot_note_visible(&self) -> bool {
        self.autopilot_note
    }

    /// The keyboard-active entry while the menu is open.
    pub fn active_index(&self) -> usize {
        self.active_index
    }

    /// The effectively displayed account (explicit selection or the first).
    pub fn selected_account(&self) -> Option<&AccountSummary> {
        let id = self
            .selected
            .or_else(|| self.accounts.first().map(|a| a.id))?;
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn selected_id(&self) -> Option<i64> {
        self.selected_account().map(|a| a.id)
    }

    /// A manual choice wins and suppresses the autopilot note.
    pub fn select(&mut self, account_id: i64, cx: &mut Context<Self>) {
        if self.accounts.iter().any(|a| a.id == account_id) {
            self.selected = Some(account_id);
            self.manually_selected = true;
            self.autopilot_note = false;
        }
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
                .position(|a| Some(a.id) == self.selected_id())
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
        if let Some(account) = self.accounts.get(self.active_index) {
            let id = account.id;
            self.select(id, cx);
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
                if let Some(account) = self.accounts.get(index) {
                    let id = account.id;
                    self.select(id, cx);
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
        self.selected = Some(plan.account_id);
        self.autopilot_note = plan.show_note;
        cx.notify();
        plan.show_note
    }

    /// Hides the autopilot note (after ~4 s in the live app).
    pub fn clear_autopilot_note(&mut self, cx: &mut Context<Self>) {
        self.autopilot_note = false;
        cx.notify();
    }
}

impl gpui::Render for FromAccountPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.palette();
        let accounts = self.accounts.clone();
        let selected_id = self.selected_id();
        let open = self.open;
        let active_index = self.active_index;
        let selected_account = self.selected_account().cloned();
        let trigger_swatch = selected_account
            .as_ref()
            .map(|a| account_swatch_color(a.id, p))
            .unwrap_or_else(|| rgb(p.border).into());
        let active_label = selected_account
            .as_ref()
            .map(|a| format!("{} · {}", a.name, a.email))
            .unwrap_or_else(|| self.env.label("Kein Konto", "No account").to_owned());
        div()
            .debug_selector(|| "from-picker".into())
            .track_focus(&self.focus)
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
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
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.raised))
                    .hover(|el| el.bg(rgb(p.hover)))
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                        this.toggle_open(cx);
                    }))
                    .child(
                        div()
                            .debug_selector(|| "from-picker-swatch".into())
                            .size(px(8.))
                            .rounded_full()
                            .bg(trigger_swatch),
                    )
                    .child(div().text_sm().text_color(rgb(p.text)).child(active_label))
                    .child(div().text_sm().text_color(rgb(p.text3)).child(if open {
                        "▴"
                    } else {
                        "▾"
                    })),
            )
            .when(open && accounts.len() > 1, |el| {
                el.child(
                    div()
                        .debug_selector(|| "from-picker-menu".into())
                        .flex()
                        .flex_col()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.raised))
                        .overflow_hidden()
                        .children(accounts.iter().enumerate().map(|(index, account)| {
                            let account = account.clone();
                            let id = account.id;
                            let checked = Some(id) == selected_id;
                            let keyboard_active = index == active_index;
                            let hotkey = account_hotkey_for_index(index);
                            let swatch = account_swatch_color(account.id, p);
                            div()
                                .debug_selector(|| "from-picker-entry".into())
                                .id(("from-picker-entry", index))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .text_sm()
                                .bg(rgb(if keyboard_active || checked {
                                    p.selected
                                } else {
                                    p.raised
                                }))
                                .hover(|el| el.bg(rgb(p.hover)))
                                .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                                    this.select(id, cx);
                                }))
                                .child(
                                    div()
                                        .debug_selector(|| "from-picker-entry-swatch".into())
                                        .size(px(8.))
                                        .rounded_full()
                                        .bg(swatch),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_color(rgb(p.text))
                                        .child(format!("{} · {}", account.name, account.email)),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .when(checked, |el| {
                                            el.child(div().text_color(rgb(p.accent)).child("✓"))
                                        })
                                        .when(!checked && hotkey.is_some(), |el| {
                                            el.child(
                                                div()
                                                    .debug_selector(|| "from-picker-hotkey".into())
                                                    .px_1()
                                                    .border_1()
                                                    .border_color(rgb(p.border))
                                                    .rounded_md()
                                                    .text_xs()
                                                    .text_color(rgb(p.text3))
                                                    .child(
                                                        hotkey
                                                            .map(|c| c.to_string())
                                                            .unwrap_or_default(),
                                                    ),
                                            )
                                        }),
                                )
                        })),
                )
            })
            .when(self.autopilot_note, |el| {
                el.child(
                    div()
                        .debug_selector(|| "from-autopilot-note".into())
                        .text_sm()
                        .text_color(rgb(p.accent))
                        .child(self.env.label(
                            "Automatisch nach Verlauf gewählt – du kannst das Konto ändern",
                            "Picked automatically from history — you can change the account",
                        )),
                )
            })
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
    fn from_picker_renders_and_autopilot_notes_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let env = ComposerEnv::new(theme, Mode::Light, Language::De);
            let (view, cx) =
                cx.add_window_view(|_, cx| FromAccountPicker::new(env, accounts(), cx));
            cx.run_until_parked();
            assert!(cx.debug_bounds("from-picker-trigger").is_some());
            view.read_with(cx, |picker, _| {
                assert_eq!(picker.selected_id(), Some(1));
            });

            // The autopilot switches to the history account and shows the note.
            view.update(cx, |picker, cx| {
                assert!(picker.apply_autopilot(Some(2), cx));
            });
            cx.run_until_parked();
            view.read_with(cx, |picker, _| {
                assert_eq!(picker.selected_id(), Some(2));
                assert!(picker.autopilot_note_visible());
                assert!(!picker.manually_selected);
            });
            assert!(cx.debug_bounds("from-autopilot-note").is_some());

            // A manual choice wins and suppresses the note.
            view.update(cx, |picker, cx| {
                picker.clear_autopilot_note(cx);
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
                assert!(!picker.autopilot_note_visible());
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
