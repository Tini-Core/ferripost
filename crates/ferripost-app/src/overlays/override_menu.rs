//! Category override menu for the selected thread.

use crate::type_scale::TypeScale as _;
use gpui::{
    Context, FocusHandle, IntoElement, Render, SharedString, Window, div, prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};

use crate::chrome::top_bar::kbd_hint;
use crate::keyboard::EscapeCascade;
use crate::theme::{Mode, Palette, Theme};

/// The AI categories of the override menu (`AiCategory`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AiCategory {
    Personal,
    Work,
    Newsletter,
    Promotions,
    Notifications,
    Transactional,
    Other,
}

/// One option of the menu (`OverrideOption`): key, category (`None` resets)
/// and label.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverrideOption {
    pub key: &'static str,
    pub category: Option<AiCategory>,
    pub label: StringKey,
}

/// The options in menu order (`OVERRIDE_OPTIONS`): 1–7 set, 0 resets.
pub const OVERRIDE_OPTIONS: [OverrideOption; 8] = [
    OverrideOption {
        key: "1",
        category: Some(AiCategory::Personal),
        label: StringKey::CatPersonal,
    },
    OverrideOption {
        key: "2",
        category: Some(AiCategory::Work),
        label: StringKey::CatWork,
    },
    OverrideOption {
        key: "3",
        category: Some(AiCategory::Newsletter),
        label: StringKey::CatNewsletter,
    },
    OverrideOption {
        key: "4",
        category: Some(AiCategory::Promotions),
        label: StringKey::CatPromotions,
    },
    OverrideOption {
        key: "5",
        category: Some(AiCategory::Notifications),
        label: StringKey::CatNotifications,
    },
    OverrideOption {
        key: "6",
        category: Some(AiCategory::Transactional),
        label: StringKey::CatTransactional,
    },
    OverrideOption {
        key: "7",
        category: Some(AiCategory::Other),
        label: StringKey::CatOther,
    },
    OverrideOption {
        key: "0",
        category: None,
        label: StringKey::OverrideReset,
    },
];

/// The option for a pressed key (`overrideOptionForKey`): 1–7 set, 0 hands
/// the decision back to Ferris.
pub fn override_option_for_key(key: &str) -> Option<&'static OverrideOption> {
    OVERRIDE_OPTIONS.iter().find(|option| option.key == key)
}

/// ↑↓ selection: moves the index and keeps it within the list
/// (`moveOverrideSelection`).
pub fn move_override_selection(index: usize, delta: i64) -> usize {
    (index as i64 + delta).clamp(0, OVERRIDE_OPTIONS.len() as i64 - 1) as usize
}

/// The override menu view.
pub struct OverrideMenu {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    /// The subject of the thread the menu was opened for.
    pub subject: String,
    pub selected: usize,
    /// The applied category (`None` = reset to Ferris), when one was chosen.
    pub applied: Option<Option<AiCategory>>,
    /// Set when EscapeCascade reached the menu.
    pub closed: bool,
    focus: Option<FocusHandle>,
}

/// Events the override menu emits to its host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverrideEvent {
    /// An option was picked (`None` hands the decision back to Ferris).
    Pick(Option<AiCategory>),
    /// The menu was dismissed without a pick.
    Close,
}

impl gpui::EventEmitter<OverrideEvent> for OverrideMenu {}

impl OverrideMenu {
    pub fn new(theme: Theme, mode: Mode, lang: Language, subject: String) -> Self {
        Self {
            theme,
            mode,
            lang,
            subject,
            selected: 0,
            applied: None,
            closed: false,
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    pub fn focus_handle(&self) -> Option<FocusHandle> {
        self.focus.clone()
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// Apply the option of a pressed key (1–7 set, 0 resets).
    pub fn apply_key(&mut self, key: &str) -> bool {
        let Some(option) = override_option_for_key(key) else {
            return false;
        };
        self.applied = Some(option.category);
        self.closed = true;
        true
    }

    /// Apply the roving selection (↵).
    pub fn apply_selected(&mut self) {
        let option = &OVERRIDE_OPTIONS[self.selected.min(OVERRIDE_OPTIONS.len() - 1)];
        self.applied = Some(option.category);
        self.closed = true;
    }

    pub fn move_selection(&mut self, delta: i64) {
        self.selected = move_override_selection(self.selected, delta);
    }

    /// Emit the applied pick, when one was made.
    fn emit_pick(&self, cx: &mut Context<Self>) {
        if let Some(category) = self.applied {
            cx.emit(OverrideEvent::Pick(category));
        }
    }

    /// Dismiss the menu and emit the close.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.closed = true;
        cx.emit(OverrideEvent::Close);
        cx.notify();
    }
}

impl Render for OverrideMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let radius = crate::chrome::card_radius(self.theme);
        let control = crate::chrome::control_radius(self.theme);

        let mut card = div()
            .id("override-card")
            .flex()
            .flex_col()
            .w(px(380.))
            .rounded(px(radius))
            .border_1()
            .border_color(rgb(palette.border_strong))
            .bg(rgb(palette.raised))
            .shadow_lg()
            .overflow_hidden()
            // Clicks inside the card never reach the scrim's close.
            .on_click(|_, _, cx: &mut gpui::App| cx.stop_propagation());

        // Header: the accent label over the thread subject.
        card = card.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(palette.border))
                .child(
                    div()
                        .fs_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(palette.accent))
                        .child(t(self.lang, StringKey::OverrideTitle)),
                )
                .child(
                    div()
                        .fs_md()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(palette.text))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(if self.subject.is_empty() {
                            t(self.lang, StringKey::NoSubject).to_owned()
                        } else {
                            self.subject.clone()
                        }),
                ),
        );

        // The options with their key chips; the reset row is separated.
        let rows: Vec<gpui::AnyElement> = OVERRIDE_OPTIONS
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let active = index == self.selected;
                let selector = format!("override-{}", option.key);
                div()
                    .id(SharedString::from(format!("override-{}", option.key)))
                    .debug_selector(move || selector)
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded(px(control.min(6.)))
                    .cursor_pointer()
                    .when(option.category.is_none(), |el| {
                        el.border_t_1().border_color(rgb(palette.border))
                    })
                    .when(active, |el| el.bg(rgb(palette.selected)))
                    .when(!active, |el| el.hover(|el| el.bg(rgb(palette.hover))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = index;
                        this.apply_selected();
                        this.emit_pick(cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .fs_md()
                            .when(option.category.is_none(), |el| {
                                el.text_color(rgb(palette.text3))
                            })
                            .when(option.category.is_some(), |el| {
                                el.text_color(rgb(palette.text))
                            })
                            .child(t(self.lang, option.label)),
                    )
                    .child(kbd_hint(option.key, palette, control))
                    .into_any_element()
            })
            .collect();
        card = card.child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .p_1()
                .gap_1()
                .children(rows),
        );

        // The footer like the command palette.
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .w_full()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(rgb(palette.border))
                .fs_xs()
                .text_color(rgb(palette.text3))
                .child(t(self.lang, StringKey::OverrideFooterSet))
                .child(t(self.lang, StringKey::PalChoose))
                .child(t(self.lang, StringKey::OverrideFooterClose)),
        );

        div()
            .debug_selector(|| "override-menu".into())
            .id("override-scrim")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .on_action(cx.listener(|this, _: &EscapeCascade, _, cx| {
                this.close(cx);
                // Let the shell resolve its own escape cascade too.
                cx.propagate();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                match key {
                    "up" => this.move_selection(-1),
                    "down" => this.move_selection(1),
                    "enter" => {
                        this.apply_selected();
                        this.emit_pick(cx);
                    }
                    _ => {
                        if !this.apply_key(key) {
                            return;
                        }
                        this.emit_pick(cx);
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close(cx);
                // The shell owns the overlay state; route the close through
                // its escape cascade.
                window.dispatch_action(Box::new(EscapeCascade), cx);
            }))
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .right(px(0.))
            .bottom(px(0.))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(160.))
            .bg(gpui::black().opacity(0.32))
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px, size};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn keys_one_to_seven_set_and_zero_resets() {
        for (index, option) in OVERRIDE_OPTIONS.iter().enumerate() {
            assert_eq!(override_option_for_key(option.key), Some(option));
            if index < 7 {
                assert!(option.category.is_some());
            }
        }
        assert_eq!(OVERRIDE_OPTIONS[7].key, "0");
        assert_eq!(OVERRIDE_OPTIONS[7].category, None);
        assert!(override_option_for_key("8").is_none());
        assert!(override_option_for_key("l").is_none());
    }

    #[test]
    fn selection_moves_within_the_list() {
        assert_eq!(move_override_selection(0, 1), 1);
        assert_eq!(move_override_selection(0, -1), 0);
        assert_eq!(move_override_selection(7, 1), 7);
        assert_eq!(move_override_selection(3, 2), 5);
    }

    #[test]
    fn applying_a_key_sets_the_category_and_closes() {
        let mut menu = OverrideMenu::new(
            Theme::Ferripost,
            Mode::Light,
            Language::En,
            "Invoice".to_owned(),
        );
        assert!(menu.apply_key("2"));
        assert_eq!(menu.applied, Some(Some(AiCategory::Work)));
        assert!(menu.closed);

        let mut menu = OverrideMenu::new(
            Theme::Ferripost,
            Mode::Light,
            Language::En,
            "Invoice".to_owned(),
        );
        assert!(menu.apply_key("0"));
        assert_eq!(menu.applied, Some(None));
        assert!(!menu.apply_key("9"));
    }

    #[gpui::test]
    fn clicking_a_row_picks_its_category_and_emits(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let menu = OverrideMenu::new(
                Theme::Ferripost,
                Mode::Dark,
                Language::En,
                "Invoice".to_owned(),
            )
            .with_focus(cx);
            window.focus(menu.focus.as_ref().expect("focus handle"));
            menu
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &OverrideEvent, _| {
                captured.borrow_mut().push(*event);
            })
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();

        let row = cx.debug_bounds("override-2").expect("row 2");
        cx.simulate_click(row.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |menu, _| {
            assert_eq!(menu.applied, Some(Some(AiCategory::Work)));
            assert!(menu.closed);
        });
        assert_eq!(
            events.borrow().as_slice(),
            [OverrideEvent::Pick(Some(AiCategory::Work))]
        );
    }

    #[gpui::test]
    fn number_keys_arrows_and_enter_drive_the_menu(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let menu = OverrideMenu::new(
                Theme::Ferripost,
                Mode::Dark,
                Language::En,
                "Invoice".to_owned(),
            )
            .with_focus(cx);
            window.focus(menu.focus.as_ref().expect("focus handle"));
            menu
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &OverrideEvent, _| {
                captured.borrow_mut().push(*event);
            })
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();

        // Arrow keys move the roving selection, Enter applies it.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        view.read_with(cx, |menu, _| {
            assert_eq!(menu.applied, Some(Some(AiCategory::Newsletter)));
        });
        assert_eq!(
            events.borrow().as_slice(),
            [OverrideEvent::Pick(Some(AiCategory::Newsletter))]
        );

        // A number key applies its option directly.
        view.update(cx, |menu, cx| {
            menu.closed = false;
            menu.applied = None;
            cx.notify();
        });
        cx.simulate_keystrokes("0");
        cx.run_until_parked();
        view.read_with(cx, |menu, _| {
            assert_eq!(menu.applied, Some(None));
            assert!(menu.closed);
        });
        assert_eq!(
            events.borrow().as_slice(),
            [
                OverrideEvent::Pick(Some(AiCategory::Newsletter)),
                OverrideEvent::Pick(None),
            ]
        );
    }

    #[gpui::test]
    fn override_menu_renders_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let menu =
                    OverrideMenu::new(theme, Mode::Dark, Language::De, "Rechnung".to_owned())
                        .with_focus(cx);
                window.focus(menu.focus.as_ref().expect("focus handle"));
                menu
            });
            cx.simulate_resize(size(px(1440.), px(900.)));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("override-menu").is_some(),
                "override menu must render {theme:?}"
            );
            view.update(cx, |menu, cx| {
                menu.move_selection(1);
                menu.apply_selected();
                cx.notify();
            });
            view.read_with(cx, |menu, _| {
                assert_eq!(menu.applied, Some(Some(AiCategory::Work)));
            });
        }
    }
}
