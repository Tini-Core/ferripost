//! Resizable side columns.
//!
//! Column widths (list, ferris rail) are dragged by the user and collapsible. If
//! the sum does not fit the window, the columns first shrink to their minimum,
//! then collapse automatically — the email itself always keeps [`MIN_CONTENT`]
//! of space. [`layout_panes`] is a pure function, so it is unit-testable; the
//! drag and keyboard geometry of the handle lives in [`PaneDrag`].

use crate::type_scale::TypeScale as _;
use gpui::{AnyElement, ElementId, IntoElement, SharedString, div, prelude::*, px, rgb};

use crate::icons::{IconKind, icon};
use crate::theme::Palette;
use crate::ui_kit::Look;

/// The grip is wider than its line, so it is easy to catch.
pub const HANDLE_WIDTH: f32 = 9.;
pub const COLLAPSE_WIDTH: f32 = 16.;

/// The collapsible side columns.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PaneId {
    List,
    Rail,
}

/// Width limits of a column in px.
#[derive(Clone, Copy, Debug)]
pub struct PaneLimits {
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

impl PaneId {
    pub fn limits(self) -> PaneLimits {
        match self {
            Self::List => PaneLimits {
                min: 280.,
                max: 680.,
                default: 368.,
            },
            Self::Rail => PaneLimits {
                min: 240.,
                max: 520.,
                default: 290.,
            },
        }
    }
}

/// Width of a collapsed column (rail with expand button).
pub const STRIP_WIDTH: f32 = 28.;
/// Minimum width of the email sheet including margin.
pub const MIN_CONTENT: f32 = 520.;
/// Order for shrinking/collapsing: first Ferris, the list last.
pub const SQUEEZE_ORDER: [PaneId; 2] = [PaneId::Rail, PaneId::List];
/// Dragged this far below the minimum, the column collapses.
pub const COLLAPSE_DRAG: f32 = 90.;
/// Arrow-key width step of the focused handle.
pub const KEY_STEP: f32 = 16.;
/// Sidebar width, open and collapsed to icons (CSS `.sidebar`).
pub const SIDEBAR_OPEN: f32 = 208.;
pub const SIDEBAR_COLLAPSED: f32 = 64.;

/// `clampPaneWidth`: the requested width inside the column's limits, rounded.
pub fn clamp_pane_width(id: PaneId, width: f32) -> f32 {
    let limits = id.limits();
    width.clamp(limits.min, limits.max).round()
}

/// One column as the user left it.
#[derive(Clone, Copy, Debug)]
pub struct PaneInput {
    pub id: PaneId,
    /// Expanded by the user.
    pub open: bool,
    pub width: f32,
}

/// One column after layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneOutput {
    /// Shown as a full column (otherwise as a strip).
    pub visible: bool,
    pub width: f32,
    /// Collapsed only for lack of space — the user left it open.
    pub auto_collapsed: bool,
}

/// The laid-out columns.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneLayout {
    pub list: PaneOutput,
    pub rail: PaneOutput,
}

impl PaneLayout {
    pub fn get(&self, id: PaneId) -> PaneOutput {
        match id {
            PaneId::List => self.list,
            PaneId::Rail => self.rail,
        }
    }

    fn set(&mut self, id: PaneId, output: PaneOutput) {
        match id {
            PaneId::List => self.list = output,
            PaneId::Rail => self.rail = output,
        }
    }
}

/// `layoutPanes`: fit the columns into `available` px. Columns the user
/// pinned (click on the strip) never auto-collapse.
pub fn layout_panes(panes: &[PaneInput], available: f32, pinned: &[PaneId]) -> PaneLayout {
    let mut out = PaneLayout::default();
    for pane in panes {
        out.set(
            pane.id,
            PaneOutput {
                visible: pane.open,
                width: clamp_pane_width(pane.id, pane.width),
                auto_collapsed: false,
            },
        );
    }
    let budget = |out: &PaneLayout| -> f32 {
        let mut used = MIN_CONTENT;
        for pane in panes {
            let o = out.get(pane.id);
            used += if o.visible { o.width } else { STRIP_WIDTH };
        }
        available - used
    };
    let order: Vec<PaneId> = SQUEEZE_ORDER
        .into_iter()
        .filter(|id| panes.iter().any(|pane| pane.id == *id))
        .collect();

    // 1. Shrink down to the minimum.
    for id in &order {
        let over = -budget(&out);
        if over <= 0. {
            return out;
        }
        let mut o = out.get(*id);
        if !o.visible {
            continue;
        }
        o.width = id.limits().min.max(o.width - over);
        out.set(*id, o);
    }
    // 2. Collapse (finally; pinned columns never).
    for id in &order {
        if budget(&out) >= 0. {
            return out;
        }
        let o = out.get(*id);
        if !o.visible || pinned.contains(id) {
            continue;
        }
        out.set(
            *id,
            PaneOutput {
                visible: false,
                width: o.width,
                auto_collapsed: true,
            },
        );
        // Give freed-up space back to the remaining columns.
        for other in &order {
            let mut oo = out.get(*other);
            if !oo.visible {
                continue;
            }
            let original = panes
                .iter()
                .find(|pane| pane.id == *other)
                .map_or(oo.width, |pane| pane.width);
            let wanted = clamp_pane_width(*other, original);
            let free = budget(&out).max(0.);
            oo.width = wanted.min(oo.width + free);
            out.set(*other, oo);
        }
    }
    out
}

/// The side of a column: left (handle on the right) or right (handle on the
/// left).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaneSide {
    Left,
    Right,
}

/// The outcome of ending a drag: the width to commit, or a collapse (which
/// restores the pre-drag width so expanding brings it back).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragEnd {
    Commit(f32),
    Collapse { restore_width: f32 },
}

/// The drag state of one resize handle (`ResizablePane`'s pointer logic).
#[derive(Clone, Copy, Debug)]
pub struct PaneDrag {
    id: PaneId,
    side: PaneSide,
    start_x: f32,
    start_width: f32,
    last: f32,
}

impl PaneDrag {
    pub fn begin(id: PaneId, side: PaneSide, x: f32, width: f32) -> Self {
        Self {
            id,
            side,
            start_x: x,
            start_width: width,
            last: width,
        }
    }

    /// The width for the current pointer position (the store clamps it).
    pub fn update(&mut self, x: f32) -> f32 {
        let dx = x - self.start_x;
        self.last = match self.side {
            PaneSide::Left => self.start_width + dx,
            PaneSide::Right => self.start_width - dx,
        };
        self.last
    }

    /// Pointer up: dragging far below the minimum collapses the column.
    pub fn end(self) -> DragEnd {
        if self.last < self.id.limits().min - COLLAPSE_DRAG {
            DragEnd::Collapse {
                restore_width: self.start_width,
            }
        } else {
            DragEnd::Commit(self.last)
        }
    }
}

/// Arrow-key resize of the focused handle: `grow` is
/// `(key == ArrowRight) == (side == Left)`; Enter collapses instead.
pub fn key_step_width(side: PaneSide, arrow_right: bool, stored_width: f32) -> f32 {
    let grow = arrow_right == (side == PaneSide::Left);
    stored_width + if grow { KEY_STEP } else { -KEY_STEP }
}

/// The collapsed column: a narrow strip, one click expands it again. The arrow
/// points in the direction the column opens.
pub fn pane_strip(side: PaneSide, label: &str, palette: &Palette) -> AnyElement {
    let arrow = match side {
        PaneSide::Left => IconKind::Right,
        PaneSide::Right => IconKind::Left,
    };
    div()
        .id("pane-strip")
        .w(px(STRIP_WIDTH))
        .h_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.))
        .py(px(12.))
        .bg(rgb(palette.pane))
        .border_color(rgb(palette.border))
        .map(|el| match side {
            PaneSide::Left => el.border_r_1(),
            PaneSide::Right => el.border_l_1(),
        })
        .cursor_pointer()
        .fs_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(palette.text2))
        .hover(|el| el.bg(rgb(palette.selected)).text_color(rgb(palette.text)))
        .child(icon(arrow, 14., rgb(palette.text2)))
        // GPUI cannot turn text, so the letters stand on top of each other.
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .line_height(px(15.))
                .children(label.chars().map(|letter| letter.to_string())),
        )
        .into_any_element()
}

/// The small tab in the middle of a column's inner edge that folds it away.
/// The caller places it; it is centered on the edge.
pub fn pane_collapse_button(
    side: PaneSide,
    name: &'static str,
    tip: String,
    look: Look,
    language: ferripost_core::Language,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let palette = look.palette;
    let arrow = match side {
        PaneSide::Left => IconKind::Left,
        PaneSide::Right => IconKind::Right,
    };
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "pane-collapse-{name}"
        ))))
        .debug_selector(move || format!("pane-collapse-{name}"))
        .flex()
        .items_center()
        .justify_center()
        .w(px(COLLAPSE_WIDTH))
        .h(px(40.))
        .rounded(look.small())
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.content))
        .shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0.58, 0.13, 0.14, 0.12),
            offset: gpui::point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
        }])
        .cursor_pointer()
        .occlude()
        .hover(|el| el.bg(rgb(palette.selected)))
        .tooltip(super::sidebar::tooltip_for(tip, None, language))
        .on_click(on_click)
        .child(icon(arrow, 12., rgb(palette.text2)))
        .into_any_element()
}

/// The grip over a column's inner edge. It shows a line while the pointer is
/// on it; the owning view wires dragging and the keys.
pub fn pane_resize_handle(palette: &Palette) -> AnyElement {
    div()
        .id("pane-handle")
        .group("pane-handle")
        .w(px(HANDLE_WIDTH))
        .h_full()
        .flex()
        .justify_center()
        .cursor_col_resize()
        .child(
            div()
                .w(px(3.))
                .h_full()
                .group_hover("pane-handle", |el| el.bg(rgb(palette.accent))),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(list_open: bool, rail_open: bool) -> Vec<PaneInput> {
        vec![
            PaneInput {
                id: PaneId::List,
                open: list_open,
                width: PaneId::List.limits().default,
            },
            PaneInput {
                id: PaneId::Rail,
                open: rail_open,
                width: PaneId::Rail.limits().default,
            },
        ]
    }

    /// Available width for list + center + rail at a window width with the
    /// sidebar open (208 px).
    fn available(window_width: f32) -> f32 {
        window_width - SIDEBAR_OPEN
    }

    #[test]
    fn wide_window_keeps_both_columns_at_defaults() {
        let layout = layout_panes(&inputs(true, true), available(1440.), &[]);
        assert_eq!(
            layout.list,
            PaneOutput {
                visible: true,
                width: 368.,
                auto_collapsed: false
            }
        );
        assert_eq!(
            layout.rail,
            PaneOutput {
                visible: true,
                width: 290.,
                auto_collapsed: false
            }
        );
    }

    #[test]
    fn squeeze_shrinks_rail_before_list_then_collapses_rail() {
        // 1100 px: rail shrinks to its 240 minimum, the list follows, then the
        // rail collapses and the freed space goes back to the list.
        let layout = layout_panes(&inputs(true, true), available(1100.), &[]);
        assert!(layout.list.visible);
        assert!(!layout.rail.visible);
        assert!(layout.rail.auto_collapsed);
        assert_eq!(layout.rail.width, 240.);
        // 892 available − 520 center − 28 strip = 344 for the list.
        assert_eq!(layout.list.width, 344.);
    }

    #[test]
    fn narrow_window_collapses_both_columns() {
        // 960 px: even at minimum widths nothing fits, so both collapse.
        let layout = layout_panes(&inputs(true, true), available(960.), &[]);
        assert!(!layout.list.visible);
        assert!(layout.list.auto_collapsed);
        assert!(!layout.rail.visible);
        assert!(layout.rail.auto_collapsed);
        // The center keeps its 520 px minimum.
        assert!(available(960.) - 2. * STRIP_WIDTH >= MIN_CONTENT);
    }

    #[test]
    fn minimum_window_width_collapses_both_columns_to_strips() {
        // 728 px is the shell's MIN_WIDTH (sidebar 208 + center 520). With both
        // columns open nothing fits, so both collapse to their 28 px strips.
        let layout = layout_panes(&inputs(true, true), available(728.), &[]);
        assert!(!layout.list.visible);
        assert!(layout.list.auto_collapsed);
        assert!(!layout.rail.visible);
        assert!(layout.rail.auto_collapsed);
        // What remains for the center after the two strips.
        assert_eq!(available(728.) - 2. * STRIP_WIDTH, 464.);
    }

    #[test]
    fn pinned_columns_never_auto_collapse() {
        // 960 px with the rail pinned: the list collapses instead.
        let layout = layout_panes(&inputs(true, true), available(960.), &[PaneId::Rail]);
        assert!(layout.rail.visible);
        assert!(!layout.rail.auto_collapsed);
        assert!(!layout.list.visible);
        assert!(layout.list.auto_collapsed);
        assert_eq!(layout.rail.width, 240.);
    }

    #[test]
    fn user_closed_columns_stay_closed_without_auto_collapse_flag() {
        let layout = layout_panes(&inputs(true, false), available(1440.), &[]);
        assert!(layout.list.visible);
        assert!(!layout.rail.visible);
        assert!(!layout.rail.auto_collapsed);
    }

    #[test]
    fn clamp_rounds_into_limits() {
        assert_eq!(clamp_pane_width(PaneId::List, 100.), 280.);
        assert_eq!(clamp_pane_width(PaneId::List, 1000.), 680.);
        assert_eq!(clamp_pane_width(PaneId::List, 368.4), 368.);
        assert_eq!(clamp_pane_width(PaneId::Rail, 290.), 290.);
    }

    #[test]
    fn drag_beyond_ninety_below_minimum_collapses() {
        let mut drag = PaneDrag::begin(PaneId::List, PaneSide::Left, 500., 368.);
        // Dragging the left column's right edge leftwards shrinks it.
        assert_eq!(drag.update(500. - 200.), 168.);
        // 168 < 280 − 90 = 190 → collapse, restoring the pre-drag width.
        assert_eq!(
            drag.end(),
            DragEnd::Collapse {
                restore_width: 368.
            }
        );

        let mut drag = PaneDrag::begin(PaneId::List, PaneSide::Left, 500., 368.);
        drag.update(500. - 100.);
        assert_eq!(drag.end(), DragEnd::Commit(268.));

        // The right column (rail) grows when dragged leftwards.
        let mut drag = PaneDrag::begin(PaneId::Rail, PaneSide::Right, 900., 290.);
        assert_eq!(drag.update(900. - 50.), 340.);
        assert_eq!(drag.end(), DragEnd::Commit(340.));
    }

    #[test]
    fn arrow_keys_step_in_the_opening_direction() {
        // Left column: ArrowRight grows, ArrowLeft shrinks.
        assert_eq!(key_step_width(PaneSide::Left, true, 368.), 384.);
        assert_eq!(key_step_width(PaneSide::Left, false, 368.), 352.);
        // Right column: the mirror image.
        assert_eq!(key_step_width(PaneSide::Right, true, 290.), 274.);
        assert_eq!(key_step_width(PaneSide::Right, false, 290.), 306.);
    }
}
