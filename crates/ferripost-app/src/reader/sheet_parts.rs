//! The frame that the task page and the waiting page share.

use gpui::prelude::*;
use gpui::{Div, FontWeight, SharedString, Stateful, div, px, rgb};

use crate::theme::Palette;
use crate::type_scale::TypeScale as _;

/// The scrolling column of a page.
pub fn sheet(selector: &'static str) -> Stateful<Div> {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .size_full()
        .min_w_0()
        .overflow_y_scroll()
}

/// The content of a page with its margins.
pub fn sheet_page() -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .w_full()
        .px(px(48.))
        .pt(px(44.))
        .pb(px(44.))
}

/// The headline of a page.
pub fn sheet_title(selector: &'static str, text: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .debug_selector(move || selector.into())
        .fs_xl()
        .line_tight()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text))
        .child(text.into())
}

/// Quiet text: what a part of the page is, or where it comes from.
pub fn sheet_label(text: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .fs_sm()
        .line_height(gpui::relative(1.45))
        .text_color(rgb(p.text2))
        .child(text.into())
}

pub fn hairline(p: &Palette) -> Div {
    div().flex_none().w_full().h(px(1.)).bg(rgb(p.border))
}
