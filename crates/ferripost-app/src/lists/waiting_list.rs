//! Waiting list for outstanding replies and follow-up suggestions.

use crate::type_scale::TypeScale as _;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, IntoElement, Render, SharedString, Window, div,
    prelude::*, px, rgb,
};

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, fmt, t};

use crate::lists::{empty_state, list_header};
use crate::theme::{Mode, Palette, Theme};

/// Events the waiting list emits to its host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WaitingListEvent {
    /// A row was clicked: select that message.
    Select(String),
}

/// One waiting row (a follow-up).
#[derive(Clone, Debug, PartialEq)]
pub struct WaitingRow {
    pub message_id: String,
    /// The first recipient address.
    pub to_addr: String,
    pub subject: Option<String>,
    pub days_waiting: u32,
    /// ISO timestamp of the last nudge, when nudged today.
    pub nudged_today: bool,
}

/// The waiting list view.
pub struct WaitingList {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub rows: Vec<WaitingRow>,
    pub selected_id: Option<String>,
    focus: Option<FocusHandle>,
}

impl gpui::EventEmitter<WaitingListEvent> for WaitingList {}

impl WaitingList {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            rows: Vec::new(),
            selected_id: None,
            focus: None,
        }
    }

    /// Attach the view's focus handle so key actions reach its handlers.
    pub fn with_focus(mut self, cx: &mut Context<Self>) -> Self {
        self.focus = Some(cx.focus_handle());
        self
    }

    fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// The days-silent label: "Today" at zero, otherwise the {d} template.
    pub fn days_label(&self, days: u32) -> String {
        if days == 0 {
            t(self.lang, StringKey::Today).to_owned()
        } else {
            fmt(
                self.lang,
                StringKey::DaysSilent,
                &[("d", &days.to_string())],
            )
        }
    }

    fn render_row(&self, row: &WaitingRow, palette: &Palette, entity: &Entity<Self>) -> AnyElement {
        let selected = self.selected_id.as_deref() == Some(row.message_id.as_str());
        let radius = crate::chrome::control_radius(self.theme);
        let message_id = row.message_id.clone();
        let selector = format!("waiting-row-{message_id}");
        div()
            .id(SharedString::from(format!("waiting-row-{message_id}")))
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(rgb(palette.border))
            .cursor_pointer()
            .when(selected, |el| el.bg(rgb(palette.selected)))
            .when(!selected, |el| el.hover(|el| el.bg(rgb(palette.hover))))
            .on_click({
                let entity = entity.clone();
                move |_, _, cx: &mut App| {
                    cx.update_entity(&entity, |this, cx| {
                        this.selected_id = Some(message_id.clone());
                        cx.emit(WaitingListEvent::Select(message_id.clone()));
                        cx.notify();
                    });
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .fs_md()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.text))
                            .child(if row.to_addr.is_empty() {
                                "—".to_owned()
                            } else {
                                row.to_addr.clone()
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .fs_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.accent))
                            .child(self.days_label(row.days_waiting)),
                    ),
            )
            .child(
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .italic()
                    .fs_md()
                    .text_color(rgb(palette.text2))
                    .child(format!("↳ {}", row.subject.as_deref().unwrap_or("—"))),
            )
            .when(row.nudged_today, |el| {
                el.child(
                    div().flex().child(
                        div()
                            .flex_none()
                            .border_1()
                            .border_color(rgb(palette.border))
                            .rounded(px(radius.min(4.)))
                            .px_1()
                            .fs_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(palette.text3))
                            .child(t(self.lang, StringKey::NudgedToday)),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for WaitingList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let entity = cx.entity();
        let body: AnyElement = if self.rows.is_empty() {
            empty_state(
                t(self.lang, StringKey::WaitingEmpty),
                t(self.lang, StringKey::WaitingEmptySub),
                palette,
            )
            .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .w_full()
                .children(
                    self.rows
                        .iter()
                        .map(|row| self.render_row(row, palette, &entity)),
                )
                .into_any_element()
        };

        div()
            .debug_selector(|| "waiting-list".into())
            .id("waiting-list-view")
            .when_some(self.focus.clone(), |el, focus| el.track_focus(&focus))
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .bg(rgb(palette.pane))
            .child(list_header(
                t(self.lang, StringKey::WaitingHead),
                Some(
                    div()
                        .fs_xs()
                        .text_color(rgb(palette.text3))
                        .child(t(self.lang, StringKey::WaitingSub))
                        .into_any_element(),
                ),
                palette,
            ))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px, size};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn rows() -> Vec<WaitingRow> {
        vec![
            WaitingRow {
                message_id: "m1".to_owned(),
                to_addr: "ada@example.com".to_owned(),
                subject: Some("Quarterly report".to_owned()),
                days_waiting: 0,
                nudged_today: true,
            },
            WaitingRow {
                message_id: "m2".to_owned(),
                to_addr: "bob@example.com".to_owned(),
                subject: None,
                days_waiting: 5,
                nudged_today: false,
            },
        ]
    }

    #[gpui::test]
    fn waiting_list_renders_rows_and_empty_state_in_both_themes(cx: &mut TestAppContext) {
        for theme in [Theme::Ferripost, Theme::Paper] {
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut list = WaitingList::new(theme, Mode::Light, Language::En).with_focus(cx);
                list.rows = rows();
                list.selected_id = Some("m1".to_owned());
                window.focus(list.focus.as_ref().expect("focus handle"));
                list
            });
            cx.simulate_resize(size(px(1440.), px(900.)));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("waiting-list").is_some(),
                "waiting list must render {theme:?}"
            );
            view.update(cx, |list, cx| {
                list.rows.clear();
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("waiting-list").is_some());
        }
    }

    #[gpui::test]
    fn clicking_a_row_selects_it_and_emits(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut list =
                WaitingList::new(Theme::Ferripost, Mode::Light, Language::En).with_focus(cx);
            list.rows = rows();
            window.focus(list.focus.as_ref().expect("focus handle"));
            list
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let captured = events.clone();
        let _subscription = view.update(cx, |_, cx| {
            cx.subscribe_self(move |_, event: &WaitingListEvent, _| {
                captured.borrow_mut().push(event.clone());
            })
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("waiting-row-m2").expect("row m2");
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |list, _| list.selected_id.clone()),
            Some("m2".to_owned())
        );
        assert_eq!(
            events.borrow().as_slice(),
            [WaitingListEvent::Select("m2".to_owned())]
        );
    }

    #[test]
    fn days_label_is_today_at_zero() {
        let list = WaitingList::new(Theme::Ferripost, Mode::Light, Language::En);
        assert_eq!(list.days_label(0), "today");
        assert_eq!(list.days_label(3), "3d silent");
        let list = WaitingList::new(Theme::Ferripost, Mode::Light, Language::De);
        assert_eq!(list.days_label(0), "heute");
        assert_eq!(list.days_label(3), "seit 3 T.");
    }
}
