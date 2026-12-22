//! Empty state for the center pane.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, IntoElement, div, prelude::*, px, rgb};

use crate::icons::{FerrisPose, ferris_static};
use crate::theme::Palette;

/// The centered empty state (`SheetEmpty`).
pub fn sheet_empty(line: &str, sub: &str, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .flex_col()
        .items_center()
        .justify_center()
        .p(px(24.))
        .child(
            div()
                .mb(px(10.))
                .child(ferris_static(FerrisPose::Asleep, 32., rgb(palette.text))),
        )
        .child(
            div()
                .italic()
                .fs_lg()
                .line_tight()
                .text_color(rgb(palette.text2))
                .child(line.to_owned()),
        )
        .child(
            div()
                .mt(px(8.))
                .fs_sm()
                .line_height(gpui::relative(1.45))
                .text_color(rgb(palette.text3))
                .child(sub.to_owned()),
        )
        .into_any_element()
}
