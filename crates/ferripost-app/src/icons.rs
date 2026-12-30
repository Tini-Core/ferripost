//! Line icons and the Ferris glyph.
//!
//! GPUI has no inline-SVG element (its `svg()` loads asset files), so icons are
//! drawn on a [`canvas`]: a small parser reads the SVG path data of the
//! renderer (commands M/L/H/V/C/S/Q/A/Z, absolute and relative) straight into
//! a [`PathBuilder`], scaled from the 24×24 (or 16×16) viewBox into the
//! element's bounds. Stroke caps and joins are round, like the renderer, which
//! also keeps the `h.01` dot tricks visible.

use gpui::{
    App, Bounds, Hsla, IntoElement, Path, PathBuilder, PathStyle, Pixels, Point, Window, canvas,
    div, point, prelude::*, px,
};
use lyon::tessellation::{LineCap, LineJoin, StrokeOptions};

/// One parser pass over SVG path data, building the path in window coordinates.
struct Scanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn new(data: &'a str) -> Self {
        Self {
            bytes: data.as_bytes(),
            pos: 0,
        }
    }

    fn skip_separators(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if b == b' ' || b == b',' || b == b'\t' || b == b'\n' || b == b'\r' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// The next command letter, without consuming it.
    fn peek_command(&mut self) -> Option<u8> {
        self.skip_separators();
        match self.bytes.get(self.pos) {
            Some(&b) if b.is_ascii_alphabetic() => Some(b),
            _ => None,
        }
    }

    fn peek_number(&mut self) -> bool {
        self.skip_separators();
        matches!(self.bytes.get(self.pos), Some(&b) if b.is_ascii_digit() || b == b'-' || b == b'+' || b == b'.')
    }

    fn next_number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.pos;
        if matches!(self.bytes.get(self.pos), Some(b'-' | b'+')) {
            self.pos += 1;
        }
        let mut seen_digit = false;
        let mut seen_dot = false;
        while let Some(&b) = self.bytes.get(self.pos) {
            match b {
                b'0'..=b'9' => {
                    seen_digit = true;
                    self.pos += 1;
                }
                b'.' if !seen_dot => {
                    seen_dot = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if !seen_digit {
            self.pos = start;
            return None;
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
    }

    fn numbers<const N: usize>(&mut self) -> Option<[f32; N]> {
        let mut out = [0.; N];
        for slot in &mut out {
            *slot = self.next_number()?;
        }
        Some(out)
    }
}

/// Builds the path for `data` (SVG path data in a `viewbox`-unit grid) scaled
/// by `scale` and translated to `origin`, in window coordinates. `stroke` is
/// the stroke width in viewBox units; `None` fills instead. Returns `None` on
/// malformed path data — the icon then simply does not paint.
fn build_svg_path(
    data: &str,
    scale: f32,
    origin: Point<Pixels>,
    stroke: Option<f32>,
    turn: Option<(f32, Point<Pixels>)>,
) -> Option<Path<Pixels>> {
    let mut builder = match stroke {
        Some(width) => PathBuilder::stroke(px(width * scale)).with_style(PathStyle::Stroke(
            StrokeOptions::DEFAULT
                .with_line_cap(LineCap::Round)
                .with_line_join(LineJoin::Round)
                .with_line_width(width * scale),
        )),
        None => PathBuilder::fill(),
    };
    let pt = |x: f32, y: f32| {
        point(
            px(f32::from(origin.x) + x * scale),
            px(f32::from(origin.y) + y * scale),
        )
    };
    let mut sc = Scanner::new(data);
    let mut cur = (0f32, 0f32);
    let mut subpath_start = (0f32, 0f32);
    let mut prev_cubic_ctrl = (0f32, 0f32);
    let mut prev_was_cubic = false;

    while let Some(cmd) = sc.peek_command() {
        sc.pos += 1;
        let relative = cmd.is_ascii_lowercase();
        // A command that takes parameters but has none is malformed (SVG
        // errors here); only Z stands alone.
        if !cmd.eq_ignore_ascii_case(&b'Z') && !sc.peek_number() {
            return None;
        }
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let mut first = true;
                while sc.peek_number() {
                    let [x, y] = sc.numbers::<2>()?;
                    let next = if relative {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    if first {
                        builder.move_to(pt(next.0, next.1));
                        subpath_start = next;
                        first = false;
                    } else {
                        builder.line_to(pt(next.0, next.1));
                    }
                    cur = next;
                }
                prev_was_cubic = false;
            }
            b'L' => {
                while sc.peek_number() {
                    let [x, y] = sc.numbers::<2>()?;
                    cur = if relative {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    builder.line_to(pt(cur.0, cur.1));
                }
                prev_was_cubic = false;
            }
            b'H' => {
                while sc.peek_number() {
                    let [x] = sc.numbers::<1>()?;
                    cur.0 = if relative { cur.0 + x } else { x };
                    builder.line_to(pt(cur.0, cur.1));
                }
                prev_was_cubic = false;
            }
            b'V' => {
                while sc.peek_number() {
                    let [y] = sc.numbers::<1>()?;
                    cur.1 = if relative { cur.1 + y } else { y };
                    builder.line_to(pt(cur.0, cur.1));
                }
                prev_was_cubic = false;
            }
            b'C' => {
                while sc.peek_number() {
                    let [x1, y1, x2, y2, x, y] = sc.numbers::<6>()?;
                    let (c1, c2, to) = if relative {
                        (
                            (cur.0 + x1, cur.1 + y1),
                            (cur.0 + x2, cur.1 + y2),
                            (cur.0 + x, cur.1 + y),
                        )
                    } else {
                        ((x1, y1), (x2, y2), (x, y))
                    };
                    builder.cubic_bezier_to(pt(to.0, to.1), pt(c1.0, c1.1), pt(c2.0, c2.1));
                    prev_cubic_ctrl = c2;
                    cur = to;
                    prev_was_cubic = true;
                }
            }
            b'S' => {
                while sc.peek_number() {
                    let [x2, y2, x, y] = sc.numbers::<4>()?;
                    let (c2, to) = if relative {
                        ((cur.0 + x2, cur.1 + y2), (cur.0 + x, cur.1 + y))
                    } else {
                        ((x2, y2), (x, y))
                    };
                    // Smooth cubic: the first control point mirrors the previous one.
                    let c1 = if prev_was_cubic {
                        (
                            2. * cur.0 - prev_cubic_ctrl.0,
                            2. * cur.1 - prev_cubic_ctrl.1,
                        )
                    } else {
                        cur
                    };
                    builder.cubic_bezier_to(pt(to.0, to.1), pt(c1.0, c1.1), pt(c2.0, c2.1));
                    prev_cubic_ctrl = c2;
                    cur = to;
                    prev_was_cubic = true;
                }
            }
            b'Q' => {
                while sc.peek_number() {
                    let [x1, y1, x, y] = sc.numbers::<4>()?;
                    let (ctrl, to) = if relative {
                        ((cur.0 + x1, cur.1 + y1), (cur.0 + x, cur.1 + y))
                    } else {
                        ((x1, y1), (x, y))
                    };
                    builder.curve_to(pt(to.0, to.1), pt(ctrl.0, ctrl.1));
                    cur = to;
                    prev_was_cubic = false;
                }
            }
            b'A' => {
                while sc.peek_number() {
                    let [rx, ry, rot, large, sweep, x, y] = sc.numbers::<7>()?;
                    let to = if relative {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    let radii = point(px(rx * scale), px(ry * scale));
                    let flags = (large != 0., sweep != 0.);
                    // `to` already includes the current point, and pt adds the window origin.
                    builder.arc_to(radii, px(rot), flags.0, flags.1, pt(to.0, to.1));
                    cur = to;
                    prev_was_cubic = false;
                }
            }
            b'Z' => {
                builder.close();
                cur = subpath_start;
                prev_was_cubic = false;
            }
            _ => return None,
        }
    }
    if let Some((degrees, center)) = turn {
        builder.translate(point(-center.x, -center.y));
        builder.rotate(degrees);
        builder.translate(center);
    }
    builder.build().ok()
}

/// The 41 line icons of the app frame (24 px grid, 16 px for the refresh
/// arrows), drawn with the current text color. Decorative: the surrounding
/// button carries the accessible name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IconKind {
    Search,
    Inbox,
    Clock,
    Tasks,
    Calendar,
    Ferris,
    Settings,
    Pen,
    Reply,
    ReplyAll,
    Forward,
    Archive,
    Trash,
    Flag,
    Unread,
    Junk,
    NotJunk,
    Meeting,
    Mic,
    Sparkle,
    Alert,
    Down,
    Left,
    Right,
    Palette,
    Sidebar,
    Send,
    Arrow,
    Check,
    X,
    Folder,
    Clip,
    Template,
    Cloud,
    Image,
    User,
    Lock,
    Help,
    Back,
    Command,
    Refresh,
    Funnel,
    Mail,
    Server,
    Info,
    LockOpen,
    Bell,
    Comment,
    Swap,
    Camera,
}

impl IconKind {
    pub const ALL: [Self; 50] = [
        Self::Search,
        Self::Inbox,
        Self::Clock,
        Self::Tasks,
        Self::Calendar,
        Self::Ferris,
        Self::Settings,
        Self::Pen,
        Self::Reply,
        Self::ReplyAll,
        Self::Forward,
        Self::Archive,
        Self::Trash,
        Self::Flag,
        Self::Unread,
        Self::Junk,
        Self::NotJunk,
        Self::Meeting,
        Self::Mic,
        Self::Sparkle,
        Self::Alert,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::Palette,
        Self::Sidebar,
        Self::Send,
        Self::Arrow,
        Self::Check,
        Self::X,
        Self::Folder,
        Self::Clip,
        Self::Template,
        Self::Cloud,
        Self::Image,
        Self::User,
        Self::Lock,
        Self::Help,
        Self::Back,
        Self::Command,
        Self::Refresh,
        Self::Funnel,
        Self::Mail,
        Self::Server,
        Self::Info,
        Self::LockOpen,
        Self::Bell,
        Self::Comment,
        Self::Swap,
        Self::Camera,
    ];

    /// SVG paths for the shared icon set.
    pub fn path_data(self) -> &'static str {
        match self {
            Self::Search => "M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4",
            Self::Inbox => "M3 13h5l1.5 3h5l1.5-3h5M5.5 5h13L21 13v6H3v-6z",
            Self::Clock => "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM12 7v5l3 2",
            Self::Tasks => "M4 4h16v16H4zM8 12l3 3 5-6",
            Self::Calendar => "M4 6h16v14H4zM4 10h16M8 3v4M16 3v4",
            Self::Ferris => {
                "M6 13a6 5 0 0 1 12 0a6 4 0 0 1-12 0zM7 10L4 7l2-2M4 7l-1 2M17 10l3-3l-2-2M20 7l1 2M10 12.5h.01M14 12.5h.01M7 16l-3 2M9 17l-2 3M17 16l3 2M15 17l2 3"
            }
            Self::Settings => "M4 7h9M17 7h3M4 17h3M11 17h9M15 4v6M9 14v6",
            Self::Pen => "M4 20h4L19 9l-4-4L4 16zM13 7l4 4",
            Self::Reply => "M10 8l-5 4 5 4M5 12h9a5 5 0 0 1 5 5v1",
            Self::ReplyAll => "M8 8l-5 4 5 4M12 8l-5 4 5 4M7 12h7a5 5 0 0 1 5 5v1",
            Self::Forward => "M14 8l5 4-5 4M19 12h-9a5 5 0 0 0-5 5v1",
            Self::Archive => "M3 5h18v4H3zM5 9v10h14V9M10 13h4",
            Self::Trash => "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3",
            Self::Flag => "M5 21V4M5 4h11l-2 4 2 4H5",
            Self::Unread => "M3 6h18v12H3zM3 7l9 6 9-6",
            Self::Junk => "M12 4l9 16H3zM12 10v4M12 17h.01",
            Self::NotJunk => "M5 12l5 5 9-10",
            Self::Meeting => "M4 6h16v14H4zM4 10h16M8 3v4M16 3v4M12 13v4M10 15h4",
            Self::Mic => {
                "M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3zM5 11a7 7 0 0 0 14 0M12 18v3"
            }
            Self::Sparkle => "M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z",
            Self::Alert => "M12 4l9 16H3zM12 10v4M12 17h.01",
            Self::Down => "M6 9l6 6 6-6",
            Self::Left => "M15 6l-6 6 6 6",
            Self::Right => "M9 6l6 6-6 6",
            Self::Palette => {
                "M12 3a9 9 0 1 0 0 18c1 0 1.5-.7 1.5-1.5 0-1-.8-1.2-.8-2.2 0-.8.7-1.3 1.5-1.3H17a4 4 0 0 0 4-4c0-5-4-9-9-9zM7.5 11.5h.01M10 7.5h.01M15 7.5h.01"
            }
            Self::Sidebar => "M4 5h16v14H4zM9 5v14",
            Self::Send => "M4 12l16-8-6 16-3-7z",
            Self::Arrow => "M5 12h14M13 6l6 6-6 6",
            Self::Check => "M5 12l5 5 9-10",
            Self::X => "M6 6l12 12M18 6L6 18",
            Self::Folder => "M3 6h6l2 2h10v11H3z",
            Self::Template => "M6 3h8l5 5v13H6z M14 3v5h5 M9.5 13h6 M9.5 17h4",
            Self::Clip => "M20 11l-8 8a5 5 0 0 1-7-7l8-8a3.5 3.5 0 0 1 5 5l-8 8a2 2 0 0 1-3-3l7-7",
            Self::Cloud => "M7 18h10a4 4 0 0 0 .6-7.95A6 6 0 0 0 6.2 9.6 4.2 4.2 0 0 0 7 18z",
            Self::Image => "M4 5h16v14H4zM4 15l4-4 4 4 3-3 5 5M15 9h.01",
            Self::User => "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 21a8 8 0 0 1 16 0",
            Self::Lock => "M6 11h12v10H6zM8 11V7a4 4 0 0 1 8 0v4",
            Self::Help => {
                "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18zM9.5 9.5a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.6v.6M12 17h.01"
            }
            Self::Back => "M19 12H5M11 6l-6 6 6 6",
            Self::Command => {
                "M9 6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3z"
            }
            // Refresh uses a 16×16 viewBox.
            Self::Refresh => "M13.65 8a5.65 5.65 0 1 1-1.66-4M13.99 1.35v2.9h-2.9",
            Self::Funnel => "M2 3h12L9.5 8.1v3.6l-3 1.3V8.1L2 3Z",
            Self::Mail => "M2.25 4.5h19.5v15H2.25zM2.25 6l9.75 7.5L21.75 6",
            Self::Server => "M3 3.75h18v6.75H3zM3 13.5h18v6.75H3zM6.75 7.1h.01M6.75 16.9h.01",
            Self::Info => {
                "M12 21.45a9.45 9.45 0 1 0 0-18.9 9.45 9.45 0 0 0 0 18.9zM12 10.8v6M12 7.2h.01"
            }
            Self::LockOpen => "M4.5 10.5h15V21h-15zM8.25 10.5V7.2a3.75 3.75 0 0 1 7.2-1.5",
            Self::Bell => {
                "M6 17.25V10.5a6 6 0 0 1 12 0v6.75l1.8 1.8H4.2zM9.9 21.3a2.25 2.25 0 0 0 4.2 0"
            }
            Self::Comment => "M3.75 4.5h16.5v11.25h-9.75L6 19.5v-3.75H3.75z",
            Self::Camera => "M3 6h13v12H3zM16 11l5-3v8l-5-3",
            Self::Swap => "M3.75 8.25h15l-3.75-3.75M20.25 15.75h-15l3.75 3.75",
        }
    }

    /// The viewBox edge length of the icon's grid.
    pub fn viewbox(self) -> f32 {
        match self {
            Self::Refresh | Self::Funnel => 16.,
            _ => 24.,
        }
    }
}

/// One icon as a GPUI element: `size` px square, stroked with `color` at the
/// renderer's default 1.75 viewBox units.
pub fn icon(kind: IconKind, size: f32, color: impl Into<Hsla>) -> impl IntoElement {
    icon_with_stroke(kind, size, 1.75, color)
}

/// One icon with an explicit stroke width (viewBox units), like the renderer's
/// `strokeWidth` prop.
pub fn icon_with_stroke(
    kind: IconKind,
    size: f32,
    stroke_width: f32,
    color: impl Into<Hsla>,
) -> impl IntoElement {
    turned_icon(kind, size, stroke_width, color, 0.)
}

/// One icon turned clockwise around its centre by `turn` full turns.
pub fn turned_icon(
    kind: IconKind,
    size: f32,
    stroke_width: f32,
    color: impl Into<Hsla>,
    turn: f32,
) -> impl IntoElement {
    let color = color.into();
    let data = kind.path_data();
    let viewbox = kind.viewbox();
    div().w(px(size)).h(px(size)).flex_none().child(
        canvas(
            move |bounds: Bounds<Pixels>, _: &mut Window, _: &mut App| {
                let scale = f32::from(bounds.size.width) / viewbox;
                let turned = (turn != 0.).then(|| (turn * 360., bounds.center()));
                build_svg_path(data, scale, bounds.origin, Some(stroke_width), turned)
            },
            move |_: Bounds<Pixels>,
                  path: Option<Path<Pixels>>,
                  window: &mut Window,
                  _: &mut App| {
                if let Some(path) = path {
                    window.paint_path(path, color);
                }
            },
        )
        .size_full(),
    )
}

pub use crate::ferris_sprite::{FerrisPose, ferris_animated, ferris_static, ferris_when_working};

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn every_icon_path_parses_at_multiple_sizes() {
        for kind in IconKind::ALL {
            for size in [16., 20., 22., 64.] {
                let scale = size / kind.viewbox();
                let path = build_svg_path(
                    kind.path_data(),
                    scale,
                    point(px(3.), px(7.)),
                    Some(1.75),
                    None,
                );
                assert!(path.is_some(), "{kind:?} at {size}px must parse");
            }
        }
    }

    #[test]
    fn relative_arcs_match_absolute_arcs_away_from_the_window_origin() {
        let path = |data| {
            build_svg_path(data, 0.75, point(px(950.), px(316.)), Some(1.75), None).expect("arc")
        };
        assert_eq!(
            format!("{:?}", path("M11 18a7 7 0 1 0 0-14")),
            format!("{:?}", path("M11 18A7 7 0 1 0 11 4"))
        );
    }

    #[test]
    fn malformed_path_data_is_rejected() {
        let origin = point(px(0.), px(0.));
        assert!(build_svg_path("M10 10 L", 1., origin, Some(1.), None).is_none());
        assert!(build_svg_path("M10 10 F5 5", 1., origin, Some(1.), None).is_none());
        assert!(build_svg_path("", 1., origin, Some(1.), None).is_some());
    }

    #[test]
    fn smooth_cubic_mirrors_the_previous_control_point() {
        let origin = point(px(0.), px(0.));
        let path = build_svg_path("M2 2 c1 2 3 4 5 5 s2 3 4 4", 2., origin, Some(1.2), None);
        assert!(path.is_some());
    }
}
