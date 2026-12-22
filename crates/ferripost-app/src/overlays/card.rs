//! The frame that the palette, the help and the category menu share.

use crate::keyboard::EscapeCascade;
use crate::type_scale::TypeScale as _;
use crate::ui_kit::Look;
use gpui::{
    BoxShadow, Div, FontWeight, Stateful, StyleRefinement, div, hsla, point, prelude::*, px, rgb,
};

/// The dimmed window behind a card. A click on it closes the overlay, through
/// the shell's escape cascade.
pub fn scrim(id: &'static str, top: f32) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(top))
        .bg(gpui::black().opacity(0.28))
        .on_click(|_, window, cx| window.dispatch_action(Box::new(EscapeCascade), cx))
}

pub fn card(id: &'static str, width: f32, look: Look) -> Stateful<Div> {
    let p = look.palette;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_col()
        .w(px(width))
        .rounded(look.card())
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.raised))
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., 0.18),
            offset: point(px(0.), px(12.)),
            blur_radius: px(32.),
            spread_radius: px(0.),
        }])
        // Clicks inside never reach the scrim.
        .on_click(|_, _, cx| cx.stop_propagation())
}

/// One choice of a card, over its whole width.
pub fn option_row(active: bool, look: Look) -> Div {
    let p = look.palette;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(11.))
        .min_h(px(39.))
        .py(px(4.))
        .pl(px(17.))
        .pr(px(16.))
        .line_height(gpui::relative(1.3))
        .fs_md()
        .text_color(rgb(p.text))
        .cursor_pointer()
        .hover(|el: StyleRefinement| el.bg(rgb(p.selected)))
        .when(active, |el| el.bg(rgb(p.selected)))
}

pub fn footer(look: Look) -> Div {
    let p = look.palette;
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap(px(16.))
        .px(px(16.))
        .py(px(8.))
        .border_t_1()
        .border_color(rgb(p.border))
        .fs_xs()
        .text_color(rgb(p.text2))
}

/// A small bold heading of a group in a card.
pub fn group_label(text: &'static str, look: Look) -> Div {
    div()
        .fs_xs()
        .line_tight()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(look.palette.text2))
        .child(text)
}
