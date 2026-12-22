//! Square corners in the Letterpress theme.
//!
//! One rule instead of a radius per component: every corner that is set with
//! [`Corners`] is square while the Letterpress theme is on. Status dots, the
//! sender's avatar and the pictures of a signature stay round, so they use
//! GPUI's own `rounded_*` methods.

use std::cell::Cell;

use gpui::{Styled, px};

use crate::theme::Theme;

thread_local! {
    /// Views are only drawn on the main thread, which also sets this.
    static SQUARE: Cell<bool> = const { Cell::new(false) };
}

/// Called before a window is drawn.
pub fn apply(theme: Theme) {
    SQUARE.set(theme == Theme::Paper);
}

pub trait Corners: Styled + Sized {
    /// Corners with a radius in px.
    fn corner(self, radius: f32) -> Self {
        self.rounded(px(if SQUARE.get() { 0. } else { radius }))
    }

    /// A pill or a circle.
    fn corner_full(self) -> Self {
        self.corner(9999.)
    }
}

impl<T: Styled> Corners for T {}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AbsoluteLength, div};

    #[test]
    fn only_letterpress_is_square() {
        let radius = || div().corner(6.).style().corner_radii.top_left;
        for (theme, expected) in [(Theme::Paper, 0.), (Theme::Nord, 6.)] {
            apply(theme);
            assert_eq!(radius(), Some(AbsoluteLength::Pixels(px(expected))));
        }
    }
}
