//! Where a native web view goes, and which parts of it the interface covers.
//! All rectangles count from the top left.

/// A rectangle in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ViewRect {
    /// The same rectangle, counted from the corner of `other`.
    pub fn relative_to(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
            ..self
        }
    }
}

/// The place of a web view in its window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    /// The whole mail, also the parts that are scrolled out of sight.
    pub content: ViewRect,
    /// The part of the window in which the mail may show.
    pub visible: ViewRect,
    /// Menus and notices that lie on top of the mail.
    pub covers: Vec<ViewRect>,
    /// A menu is open: a click on the mail closes it and does nothing else.
    pub clicks_blocked: bool,
}

/// What is left of `area` without the `covers`, as rectangles that do not
/// overlap.
#[cfg(any(target_os = "macos", test))]
pub(super) fn uncovered(area: ViewRect, covers: &[ViewRect]) -> Vec<ViewRect> {
    let mut parts = vec![area];
    for cover in covers {
        parts = parts
            .into_iter()
            .flat_map(|part| without(part, *cover))
            .collect();
    }
    parts
}

/// The up to four rectangles around `hole` inside `part`.
#[cfg(any(target_os = "macos", test))]
fn without(part: ViewRect, hole: ViewRect) -> Vec<ViewRect> {
    let (right, bottom) = (part.x + part.width, part.y + part.height);
    let hole_left = hole.x.clamp(part.x, right);
    let hole_right = (hole.x + hole.width).clamp(part.x, right);
    let hole_top = hole.y.clamp(part.y, bottom);
    let hole_bottom = (hole.y + hole.height).clamp(part.y, bottom);
    if hole_left >= hole_right || hole_top >= hole_bottom {
        return vec![part];
    }
    let middle = |x, width| ViewRect {
        x,
        y: hole_top,
        width,
        height: hole_bottom - hole_top,
    };
    [
        ViewRect {
            height: hole_top - part.y,
            ..part
        },
        middle(part.x, hole_left - part.x),
        middle(hole_right, right - hole_right),
        ViewRect {
            y: hole_bottom,
            height: bottom - hole_bottom,
            ..part
        },
    ]
    .into_iter()
    .filter(|rect| rect.width > 0. && rect.height > 0.)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ViewRect {
        ViewRect {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether a point shows the mail, for every point of a coarse grid.
    fn shown(parts: &[ViewRect], x: f64, y: f64) -> usize {
        parts
            .iter()
            .filter(|p| x >= p.x && x < p.x + p.width && y >= p.y && y < p.y + p.height)
            .count()
    }

    #[test]
    fn every_point_is_shown_once_or_covered() {
        let area = rect(0., 0., 100., 80.);
        // Inside, over a corner, overlapping each other, and outside.
        let covers = [
            rect(20., 20., 30., 20.),
            rect(40., 30., 30., 30.),
            rect(90., 70., 40., 40.),
            rect(-10., -10., 15., 15.),
            rect(200., 0., 10., 10.),
        ];
        let parts = uncovered(area, &covers);
        for x in 0..100 {
            for y in 0..80 {
                let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                let covered = shown(&covers, x, y) > 0;
                assert_eq!(shown(&parts, x, y), usize::from(!covered), "at {x}, {y}");
            }
        }
    }

    #[test]
    fn a_full_cover_leaves_nothing_and_none_leaves_all() {
        let area = rect(0., 0., 10., 10.);
        assert!(uncovered(area, &[rect(-1., -1., 20., 20.)]).is_empty());
        assert_eq!(uncovered(area, &[]), vec![area]);
    }
}
