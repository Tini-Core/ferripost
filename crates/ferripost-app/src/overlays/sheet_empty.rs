//! Empty state for the center pane.

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, IntoElement, div, prelude::*, rgb};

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
        .p_6()
        .child(
            div()
                .mb_2()
                .child(ferris_static(FerrisPose::Asleep, 40., rgb(palette.accent))),
        )
        .child(
            div()
                .italic()
                .fs_lg()
                .text_color(rgb(palette.text2))
                .child(line.to_owned()),
        )
        .child(
            div()
                .mt_2()
                .fs_xs()
                .text_color(rgb(palette.text3))
                .child(sub.to_owned()),
        )
        .into_any_element()
}
