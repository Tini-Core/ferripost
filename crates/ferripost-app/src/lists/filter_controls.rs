//! The filter rows above the lists: a label, the current choice, a funnel
//! button and the menu it opens.

use std::rc::Rc;

use ferripost_core::i18n::{StringKey, t};
use gpui::{
    AnyElement, App, Entity, IntoElement, SharedString, Stateful, div, prelude::*, px, rgb,
};

use crate::chrome::sidebar::tooltip_for;
use crate::icons::{IconKind, icon_with_stroke};
use crate::lists::Mbox;
use crate::lists::inbox_list::InboxList;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;

/// The label in front of a filter ("Account", "Filter", "Status").
pub fn filter_label(label: &'static str, look: Look) -> AnyElement {
    div()
        .flex_none()
        .text_color(rgb(look.palette.text3))
        .child(label)
        .into_any_element()
}

/// The button that opens a filter menu.
pub fn funnel_button(
    id: &'static str,
    open: bool,
    active: bool,
    look: Look,
) -> Stateful<gpui::Div> {
    let palette = look.palette;
    let color = if active {
        palette.accent
    } else {
        palette.text2
    };
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.))
        .h(px(20.))
        .cursor_pointer()
        .when(open, |el| el.bg(rgb(palette.selected)))
        .hover(|el| el.bg(rgb(palette.selected)))
        .child(icon_with_stroke(IconKind::Funnel, 13., 1.35, rgb(color)))
}

/// The menu under a filter. It floats above the list; clicks inside it do not
/// close it.
pub fn filter_popup(id: &'static str, width: f32, look: Look) -> Stateful<gpui::Div> {
    look.popup()
        .id(id)
        .debug_selector(move || id.into())
        .w(px(width))
        .max_h(px(420.))
        .overflow_y_scroll()
        .on_click(|_, _, cx: &mut App| cx.stop_propagation())
}

/// The heading of a group of options.
pub fn filter_legend(label: &'static str, look: Look) -> AnyElement {
    div()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(6.))
        .border_b_1()
        .border_color(rgb(look.palette.border))
        .fs_xs()
        .line_tight()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(look.palette.accent))
        .child(label)
        .into_any_element()
}

/// One option with a check square, a label and what stands on the right.
pub struct FilterOption {
    pub id: &'static str,
    pub checked: bool,
    pub label: &'static str,
    pub note: Option<&'static str>,
    pub count: usize,
    pub key: Option<&'static str>,
}

impl FilterOption {
    pub fn render(self, look: Look, press: impl Fn(&mut App) + 'static) -> AnyElement {
        let palette = look.palette;
        let id = self.id;
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(34.))
            .px(px(10.))
            .py(px(7.))
            .border_b_1()
            .border_color(rgb(palette.border))
            .fs_xs()
            .line_tight()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(palette.text))
            .cursor_pointer()
            .hover(|el| el.bg(rgb(palette.selected)))
            .on_click(move |_, _, cx| press(cx))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(12.))
                    .border_1()
                    .border_color(rgb(palette.border_strong))
                    .bg(rgb(palette.content))
                    .when(self.checked, |el| {
                        el.child(div().size(px(6.)).bg(rgb(palette.text)))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(4.))
                    .child(self.label)
                    .children(self.note.map(|note| {
                        div()
                            .font_weight(gpui::FontWeight::NORMAL)
                            .text_color(rgb(palette.text3))
                            .child(note)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(palette.text3))
                    .child(self.count.to_string()),
            )
            .children(self.key.map(|key| look.kbd(key)))
            .into_any_element()
    }
}

/// Runs a change on the list that owns the control.
fn on_list(
    entity: &Entity<InboxList>,
    change: impl Fn(&mut InboxList, &mut gpui::Context<InboxList>) + 'static,
) -> Rc<dyn Fn(&mut App)> {
    let entity = entity.clone();
    Rc::new(move |cx| entity.update(cx, |list, cx| change(list, cx)))
}

impl InboxList {
    /// "Filter": the funnel, the active filters and "reset".
    pub(super) fn filter_menu(&self, look: Look, entity: &Entity<Self>) -> AnyElement {
        let palette = look.palette;
        let active = self.needs_you_only;
        let matches = self.needs_you_match_count();
        let toggle_menu = on_list(entity, |list, cx| {
            list.filter_menu_open = !list.filter_menu_open;
            cx.notify();
        });
        let (frame, fill) = if active {
            (palette.accent, palette.accent)
        } else {
            (palette.border, palette.app)
        };
        let trigger = div()
            .id("inbox-filter-trigger")
            .debug_selector(|| "inbox-filter-trigger".into())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .w(px(24.))
            .h(px(22.))
            .border_1()
            .border_color(rgb(frame))
            .bg(rgb(fill))
            .cursor_pointer()
            .when(!active, |el| {
                el.when(self.filter_menu_open, |el| el.bg(rgb(palette.selected)))
                    .hover(|el| el.bg(rgb(palette.selected)))
            })
            .on_click(move |_, _, cx| toggle_menu(cx))
            .child(icon_with_stroke(
                IconKind::Funnel,
                13.,
                1.35,
                rgb(if active { palette.app } else { palette.text2 }),
            ));
        let current = if active {
            let remove = on_list(entity, |list, cx| list.set_needs_you(false, cx));
            div()
                .id("inbox-filter-chip-needsyou")
                .debug_selector(|| "inbox-filter-chip-needsyou".into())
                .flex()
                .items_center()
                .gap(px(4.))
                .py(px(3.))
                .pl(px(8.))
                .pr(px(4.))
                .border_1()
                .border_color(rgb(palette.accent))
                .text_color(rgb(palette.accent))
                .cursor_pointer()
                .on_click(move |_, _, cx| remove(cx))
                .child(format!("{} · {matches}", t(self.lang, StringKey::NeedsYou)))
                .child(div().w(px(14.)).text_center().child("×"))
                .into_any_element()
        } else {
            div()
                .text_color(rgb(palette.text3))
                .child(t(self.lang, StringKey::NeedsYouAll))
                .into_any_element()
        };

        div()
            .id("inbox-filter-menu")
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .fs_xs()
            .line_tight()
            .font_weight(gpui::FontWeight::MEDIUM)
            // Clicks inside the row never reach the list's outside-dismiss.
            .on_click(|_, _, cx: &mut App| cx.stop_propagation())
            .child(filter_label(
                t(self.lang, StringKey::NeedsYouFilterLabel),
                look,
            ))
            .child(trigger)
            .child(current)
            .when(active, |el| {
                el.child(div().flex_1()).child(self.clear_filters_link(
                    "inbox-filter-clear",
                    look,
                    entity,
                ))
            })
            .when(self.filter_menu_open, |el| {
                el.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .top(px(30.))
                            .left_0()
                            .child(self.filter_popover(look, entity, matches)),
                    )
                    .with_priority(1),
                )
            })
            .into_any_element()
    }

    /// The way to the snoozed mail and back. Shown once there is some.
    pub(super) fn snoozed_toggle(&self, look: Look, entity: &Entity<Self>) -> Option<AnyElement> {
        let open = self.mbox == Mbox::Snoozed;
        let count = self.counts.snoozed;
        if !open && (count == 0 || self.folder_label.is_some()) {
            return None;
        }
        let palette = look.palette;
        let (frame, color) = if open {
            (palette.accent, palette.accent)
        } else {
            (palette.border, palette.text2)
        };
        let toggle = on_list(entity, move |list, cx| {
            list.show(if open { Mbox::Inbox } else { Mbox::Snoozed }, cx);
        });
        let label = t(self.lang, StringKey::MboxSnoozed);
        let toggle = div()
            .id("inbox-snoozed")
            .debug_selector(|| "inbox-snoozed".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(22.))
            .px(px(7.))
            .border_1()
            .border_color(rgb(frame))
            .fs_xs()
            .line_tight()
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(color))
            .cursor_pointer()
            .hover(|el| el.bg(rgb(palette.selected)))
            .tooltip(tooltip_for(label.to_owned(), None, self.lang))
            .on_click(move |_, _, cx| toggle(cx))
            .child(icon_with_stroke(IconKind::Clock, 13., 1.5, rgb(color)))
            // Next to the chosen filter only the number has room.
            .child(if self.needs_you_only {
                count.to_string()
            } else {
                format!("{label} · {count}")
            })
            .when(open, |el| el.child("×"));
        Some(toggle.into_any_element())
    }

    fn clear_filters_link(
        &self,
        id: &'static str,
        look: Look,
        entity: &Entity<Self>,
    ) -> AnyElement {
        let palette = look.palette;
        let clear = on_list(entity, |list, cx| list.clear_filters(cx));
        div()
            .id(SharedString::from(id))
            .border_b_1()
            .border_color(rgb(palette.border))
            .text_color(rgb(if self.needs_you_only {
                palette.text2
            } else {
                palette.text3
            }))
            .when(self.needs_you_only, |el| {
                el.cursor_pointer().on_click(move |_, _, cx| clear(cx))
            })
            .child(t(self.lang, StringKey::FilterClearAll))
            .into_any_element()
    }

    fn filter_popover(&self, look: Look, entity: &Entity<Self>, matches: usize) -> AnyElement {
        let palette = look.palette;
        let show_all = on_list(entity, |list, cx| list.clear_filters(cx));
        let needs_you = on_list(entity, |list, cx| {
            let on = !list.needs_you_only;
            list.set_needs_you(on, cx);
        });
        filter_popup("inbox-filter-popover", 240., look)
            .child(filter_legend(
                t(self.lang, StringKey::FilterSectPriority),
                look,
            ))
            .child(
                FilterOption {
                    id: "inbox-filter-all",
                    checked: !self.needs_you_only,
                    label: t(self.lang, StringKey::FilterShowAll),
                    note: None,
                    count: self.total_row_count(),
                    key: None,
                }
                .render(look, move |cx| show_all(cx)),
            )
            .child(
                FilterOption {
                    id: "inbox-filter-needsyou",
                    checked: self.needs_you_only,
                    label: t(self.lang, StringKey::NeedsYou),
                    note: Some(t(self.lang, StringKey::NeedsYouRankNote)),
                    count: matches,
                    key: Some("I"),
                }
                .render(look, move |cx| needs_you(cx)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .px(px(10.))
                    .py(px(7.))
                    .fs_xs()
                    .text_color(rgb(palette.text3))
                    .child(self.clear_filters_link("inbox-filter-clear-all", look, entity))
                    .child("ESC"),
            )
            .into_any_element()
    }
}
