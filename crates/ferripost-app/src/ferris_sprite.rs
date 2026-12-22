//! Pixel-art animated Ferris mascot for Ferripost.
//!
//! Drawn directly on a GPUI [`canvas`] as pixel quads. There are two drawings:
//! 32×24 for heroes and empty states and 24×18 for badges next to text. A pixel
//! always covers a whole number of device pixels, so Ferris stays crisp at every
//! size and scale factor. Poses animate via GPUI's declarative
//! [`AnimationExt::with_animation`], without timers when unmounted.

mod frames;

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Window, canvas,
    div, fill, point, prelude::*, px, rgb, size,
};

/// Below this width the drawing with fewer, larger pixels is used.
const LARGE_FROM_WIDTH: f32 = 32.;

/// One drawing of Ferris in all poses, `W`×`H` pixels per frame.
struct Sprite<const W: usize, const H: usize> {
    idle: [&'static [u8; W]; H],
    snip_left: [&'static [u8; W]; H],
    snip_right: [&'static [u8; W]; H],
    blink: [&'static [u8; W]; H],
    scan_left: [&'static [u8; W]; H],
    scan_right: [&'static [u8; W]; H],
    listen_a: [&'static [u8; W]; H],
    listen_b: [&'static [u8; W]; H],
    sleep_a: [&'static [u8; W]; H],
    sleep_b: [&'static [u8; W]; H],
}

/// Ferris's expressive poses across the app.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FerrisPose {
    /// Resting / idle: gentle breathing bob, occasional blink and claw snip.
    #[default]
    Awake,
    /// Single blink frame (also useful for deterministic rendering tests).
    Blink,
    /// Sleeping (AI off / no key / quiet empty sheet): slow breath + floating z.
    Asleep,
    /// Thinking / drafting / searching: glancing eyes + cheerful claw taps.
    Scan,
    /// Listening / dictating: wide attentive eyes + raised pincers.
    Listen,
}

impl<const W: usize, const H: usize> Sprite<W, H> {
    /// The frame for `pose` at animation progress `delta` (0.0..=1.0).
    fn frame(&self, pose: FerrisPose, delta: f32) -> &[&'static [u8; W]; H] {
        let t = delta.rem_euclid(1.0);
        match pose {
            FerrisPose::Awake if (0.30..0.40).contains(&t) => &self.snip_left,
            FerrisPose::Awake if (0.60..0.64).contains(&t) => &self.blink,
            FerrisPose::Awake if (0.78..0.88).contains(&t) => &self.snip_right,
            FerrisPose::Awake => &self.idle,
            FerrisPose::Blink => &self.blink,
            FerrisPose::Scan if t < 0.50 => &self.scan_left,
            FerrisPose::Scan => &self.scan_right,
            FerrisPose::Listen if t < 0.50 => &self.listen_a,
            FerrisPose::Listen => &self.listen_b,
            FerrisPose::Asleep if t < 0.50 => &self.sleep_a,
            FerrisPose::Asleep => &self.sleep_b,
        }
    }

    /// Paints one frame centered in `bounds`.
    fn paint(
        &self,
        pose: FerrisPose,
        delta: f32,
        accent: Hsla,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let scale = window.scale_factor();
        let cell = cell_size(f32::from(bounds.size.width), W, scale);
        let snap = |v: f32| (v * scale).round() / scale;
        let left = snap(f32::from(bounds.center().x) - cell * W as f32 / 2.);
        let top = snap(f32::from(bounds.center().y) - cell * H as f32 / 2.);
        for (row, pixels) in self.frame(pose, delta).iter().enumerate() {
            let mut col = 0;
            // One quad per run of equal pixels.
            for run in pixels.chunk_by(|a, b| a == b) {
                if let Some(color) = pixel_color(run[0], accent) {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(left + col as f32 * cell), px(top + row as f32 * cell)),
                            size(px(run.len() as f32 * cell), px(cell)),
                        ),
                        color,
                    ));
                }
                col += run.len();
            }
        }
    }
}

/// Side of one sprite pixel: the largest whole number of device pixels with
/// which `columns` fit into `width`, at least one.
fn cell_size(width: f32, columns: usize, scale: f32) -> f32 {
    (width * scale / columns as f32 + 0.01).floor().max(1.) / scale
}

/// Duration of one animation cycle for each pose.
pub fn cycle_duration(pose: FerrisPose) -> Duration {
    match pose {
        FerrisPose::Awake => Duration::from_millis(4_800),
        FerrisPose::Blink => Duration::from_millis(4_800),
        FerrisPose::Asleep => Duration::from_millis(3_600),
        FerrisPose::Scan => Duration::from_millis(1_100),
        FerrisPose::Listen => Duration::from_millis(1_500),
    }
}

/// Resolves one pixel character into its display color.
fn pixel_color(ch: u8, accent: Hsla) -> Option<Hsla> {
    let color = match ch {
        b'O' => 0x6e1c14,
        b'o' => 0xa5331a,
        b'R' => 0xe8592c,
        b'H' => 0xff8747,
        b'L' => 0xffb37c,
        b'S' => 0xc4401f,
        b'D' => 0x9c2f19,
        b'C' => 0xff9a80,
        b'W' => 0xfff8ef,
        b'K' => 0x2a1016,
        b'M' => 0x7d1c1a,
        b'Z' => return Some(accent),
        _ => return None,
    };
    Some(rgb(color).into())
}

/// Renders Ferris at one moment of the animation into a `width` wide canvas.
fn paint_frame(pose: FerrisPose, delta: f32, width: f32, accent: Hsla) -> impl IntoElement {
    div().w(px(width)).h(px(width * 0.75)).flex_none().child(
        canvas(
            |_, _: &mut Window, _: &mut App| {},
            move |bounds, _, window, _| {
                if width < LARGE_FROM_WIDTH {
                    frames::SMALL.paint(pose, delta, accent, bounds, window);
                } else {
                    frames::LARGE.paint(pose, delta, accent, bounds, window);
                }
            },
        )
        .size_full(),
    )
}

/// Static pixel-art Ferris element (no animation — used in sidebars, idle bars,
/// and inline banners).
pub fn ferris_static(pose: FerrisPose, width: f32, accent: impl Into<Hsla>) -> impl IntoElement {
    paint_frame(pose, 0.0, width, accent.into())
}

/// Animated pixel-art Ferris element (`width` px wide, 4:3 crab proportion).
///
/// Uses GPUI's repeating [`Animation`] so Ferris subtly bobs, blinks, and snips
/// its claws in full-screen idle, glances around while scanning/drafting,
/// bounces while listening, and gently breathes with floating `z`s while asleep.
pub fn ferris_animated(
    id: impl Into<ElementId>,
    pose: FerrisPose,
    width: f32,
    accent: impl Into<Hsla>,
) -> impl IntoElement {
    let accent = accent.into();
    let anim = Animation::new(cycle_duration(pose)).repeat();
    div()
        .w(px(width))
        .h(px(width * 0.75))
        .flex_none()
        .with_animation(id, anim, move |el, delta| {
            el.child(paint_frame(pose, delta, width, accent))
        })
}

/// Renders pixel-art Ferris that animates **only** while actively working
/// (`Scan` or `Listen`), staying completely static when idle or asleep.
pub fn ferris_when_working(
    id: impl Into<ElementId>,
    pose: FerrisPose,
    width: f32,
    accent: impl Into<Hsla>,
) -> gpui::AnyElement {
    if matches!(pose, FerrisPose::Scan | FerrisPose::Listen) {
        ferris_animated(id, pose, width, accent).into_any_element()
    } else {
        ferris_static(pose, width, accent).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_frames<const W: usize, const H: usize>(
        sprite: &Sprite<W, H>,
    ) -> [&[&'static [u8; W]; H]; 10] {
        [
            &sprite.idle,
            &sprite.snip_left,
            &sprite.snip_right,
            &sprite.blink,
            &sprite.scan_left,
            &sprite.scan_right,
            &sprite.listen_a,
            &sprite.listen_b,
            &sprite.sleep_a,
            &sprite.sleep_b,
        ]
    }

    fn assert_known_colors<const W: usize, const H: usize>(sprite: &Sprite<W, H>) {
        for frame in all_frames(sprite) {
            for ch in frame.iter().flat_map(|row| row.iter()) {
                assert!(
                    *ch == b'.' || pixel_color(*ch, Hsla::default()).is_some(),
                    "unknown pixel {:?}",
                    *ch as char
                );
            }
        }
    }

    #[test]
    fn every_pixel_has_a_color() {
        assert_known_colors(&frames::LARGE);
        assert_known_colors(&frames::SMALL);
    }

    #[test]
    fn each_pose_shows_its_frames() {
        let s = &frames::LARGE;
        for (pose, delta, frame) in [
            (FerrisPose::Awake, 0.10, &s.idle),
            (FerrisPose::Awake, 0.35, &s.snip_left),
            (FerrisPose::Awake, 0.62, &s.blink),
            (FerrisPose::Awake, 0.82, &s.snip_right),
            (FerrisPose::Blink, 0.0, &s.blink),
            (FerrisPose::Scan, 0.25, &s.scan_left),
            (FerrisPose::Scan, 0.75, &s.scan_right),
            (FerrisPose::Listen, 0.20, &s.listen_a),
            (FerrisPose::Listen, 0.70, &s.listen_b),
            (FerrisPose::Asleep, 0.20, &s.sleep_a),
            (FerrisPose::Asleep, 0.70, &s.sleep_b),
        ] {
            assert_eq!(s.frame(pose, delta), frame, "{pose:?} at {delta}");
        }
    }

    #[test]
    fn a_sprite_pixel_is_always_a_whole_number_of_device_pixels() {
        assert_eq!(cell_size(24., 24, 1.), 1.);
        assert_eq!(cell_size(24., 24, 2.), 1.);
        assert_eq!(cell_size(64., 32, 1.), 2.);
        assert_eq!(cell_size(96., 32, 2.), 3.);
        // An odd width shrinks to the next crisp size, never to nothing.
        assert_eq!(cell_size(70., 32, 1.), 2.);
        assert_eq!(cell_size(10., 24, 1.), 1.);
        for scale in [1., 1.25, 1.5, 2., 3.] {
            let device = cell_size(64., 32, scale) * scale;
            assert!((device - device.round()).abs() < 1e-4);
        }
    }
}
