//! What lies on top of native views.
//!
//! On a Mac the mail is shown by a web view that floats above everything
//! GPUI draws. Menus, tooltips and notices tell here where they are, so that
//! the web view can leave that place free. Collected while a frame is laid
//! out, read while it is painted.

use gpui::{AnyElement, App, Bounds, Global, IntoElement as _, Pixels, Styled as _, canvas};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NativeCover {
    /// A dialog dims the whole window.
    pub dialog: bool,
    /// A menu is open: a click outside only closes it.
    pub menu: bool,
    pub areas: Vec<Bounds<Pixels>>,
}

impl Global for NativeCover {}

/// Starts a frame. Belongs in front of everything else in the window.
pub fn begin(dialog: bool) -> AnyElement {
    collect(move |cover, _| {
        *cover = NativeCover {
            dialog,
            ..NativeCover::default()
        };
    })
}

/// Marks the parent as a menu that takes the next click, wherever it goes.
pub fn menu() -> AnyElement {
    collect(|cover, bounds| {
        cover.menu = true;
        cover.areas.push(bounds);
    })
}

/// Marks the parent as something that may lie over a mail while the rest of
/// the mail stays usable.
pub fn notice() -> AnyElement {
    collect(|cover, bounds| cover.areas.push(bounds))
}

fn collect(change: impl FnOnce(&mut NativeCover, Bounds<Pixels>) + 'static) -> AnyElement {
    canvas(
        move |bounds, _, cx: &mut App| change(cx.default_global::<NativeCover>(), bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}
