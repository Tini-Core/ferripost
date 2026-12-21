//! Pixel-art animated Ferris mascot for Ferripost.
//!
//! Drawn directly on a GPUI [`canvas`] as razor-sharp pixel quads on a 16×12
//! retro sprite grid so Ferris stays crisp at every size (16 px inline badges
//! up to 64 px onboarding hero). Idle and active poses animate gently via
//! GPUI's declarative [`AnimationExt::with_animation`], using zero background
//! timers when unmounted.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, App, Bounds, ElementId, Hsla, IntoElement, Pixels, Window, canvas,
    div, fill, point, prelude::*, px, rgb, size,
};

/// Sprite dimensions in logical pixels (16 wide × 12 tall).
pub const SPRITE_W: usize = 16;
pub const SPRITE_H: usize = 12;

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

type Frame = [&'static str; SPRITE_H];

/// Idle neutral frame: open V-pincers, glossy pixel eyes, rosy cheeks, 6 legs.
const FRAME_IDLE: Frame = [
    ".OO..........OO.",
    "OR.O..OOOO..O.RO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRWKRRWKRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    ".O.O.O....O.O.O.",
    "O..O..O..O..O..O",
    "................",
];

/// Idle gentle bob + left claw snip + alternate leg step.
const FRAME_IDLE_LEFT: Frame = [
    "................",
    ".OO..........OO.",
    "ORRO..OOOO..O.RO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRWKRRWKRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    ".O..O.O..O.O..O.",
    "O..O........O..O",
];

/// Idle gentle bob + right claw snip + alternate leg step.
const FRAME_IDLE_RIGHT: Frame = [
    "................",
    ".OO..........OO.",
    "OR.O..OOOO..ORRO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRWKRRWKRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    "O.O..O....O..O.O",
    ".O..O......O..O.",
];

/// Cute horizontal blink frame.
const FRAME_BLINK: Frame = [
    ".OO..........OO.",
    "OR.O..OOOO..O.RO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRRRRRRRRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    ".O.O.O....O.O.O.",
    "O..O..O..O..O..O",
    "................",
];

/// Scanning left: pupils glance left, left claw snaps.
const FRAME_SCAN_LEFT: Frame = [
    ".OO..........OO.",
    "ORRO..OOOO..O.RO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRKWRRKWRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    ".O..O.O..O.O..O.",
    "O..O........O..O",
    "................",
];

/// Scanning right: pupils glance right, right claw snaps, 1 px upbeat bob.
const FRAME_SCAN_RIGHT: Frame = [
    "................",
    ".OO..........OO.",
    "OR.O..OOOO..ORRO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRWKRRWKRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    "O.O..O....O..O.O",
    ".O..O......O..O.",
];

/// Listening frame A: wide bright eyes, claws raised attentively.
const FRAME_LISTEN_A: Frame = [
    "OO............OO",
    "OR.O..OOOO..O.RO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRWWRRWWRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    ".O.O.O....O.O.O.",
    "O..O..O..O..O..O",
    "................",
];

/// Listening frame B: subtle attentive bounce.
const FRAME_LISTEN_B: Frame = [
    "................",
    "OO............OO",
    "OR.O..OOOO..O.RO",
    "ORROOHHHHHHOORRO",
    ".OORHRRRRRRHRRO.",
    ".ORRRWWRRWWRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSKKSSSSSO.",
    "..OOSSSSSSSSOO..",
    ".O.O.O....O.O.O.",
    "................",
];

/// Sleeping frame A: tucked-in crab, peaceful closed eyes, low floating 'z'.
const FRAME_SLEEP_A: Frame = [
    "................",
    ".............ZZ.",
    "......OOOO....Z.",
    "...OOHHHHHHOO...",
    ".OORHRRRRRRHRRO.",
    ".ORRRRRRRRRRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSSSSSSSSO.",
    "..OOSSSSSSSSOO..",
    "..O.O......O.O..",
    "................",
];

/// Sleeping frame B: gentle exhale bob + floating 'z' drifting up.
const FRAME_SLEEP_B: Frame = [
    ".............ZZ.",
    "..............Z.",
    "................",
    "......OOOO......",
    "...OOHHHHHHOO...",
    ".OORHRRRRRRHRRO.",
    ".ORRRRRRRRRRRRO.",
    "ORRRRKKRRKKRRRRO",
    "ORRRCRRRRRRCRRRO",
    ".OSSSSSSSSSSSSO.",
    "..OOSSSSSSSSOO..",
    "..O.O......O.O..",
];

/// Selects the sprite frame for `pose` at normalized animation progress `delta` (0.0..=1.0).
pub fn frame_for_pose(pose: FerrisPose, delta: f32) -> &'static Frame {
    let t = delta.rem_euclid(1.0);
    match pose {
        FerrisPose::Awake => {
            if t < 0.30 {
                &FRAME_IDLE
            } else if t < 0.40 {
                &FRAME_IDLE_LEFT
            } else if t < 0.60 {
                &FRAME_IDLE
            } else if t < 0.66 {
                &FRAME_BLINK
            } else if t < 0.78 {
                &FRAME_IDLE
            } else if t < 0.88 {
                &FRAME_IDLE_RIGHT
            } else {
                &FRAME_IDLE
            }
        }
        FerrisPose::Blink => &FRAME_BLINK,
        FerrisPose::Scan => {
            if t < 0.50 {
                &FRAME_SCAN_LEFT
            } else {
                &FRAME_SCAN_RIGHT
            }
        }
        FerrisPose::Listen => {
            if t < 0.50 {
                &FRAME_LISTEN_A
            } else {
                &FRAME_LISTEN_B
            }
        }
        FerrisPose::Asleep => {
            if t < 0.50 {
                &FRAME_SLEEP_A
            } else {
                &FRAME_SLEEP_B
            }
        }
    }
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

/// Resolves one pixel glyph character into its display color.
fn pixel_color(ch: u8, asleep: bool, accent: Hsla) -> Option<Hsla> {
    if asleep {
        return match ch {
            b'O' => Some(rgb(0x6e5a54).into()),
            b'R' => Some(rgb(0xa3786b).into()),
            b'H' => Some(rgb(0xbd9588).into()),
            b'S' => Some(rgb(0x88645a).into()),
            b'C' => Some(rgb(0xb88b7f).into()),
            b'W' => Some(rgb(0xf4efe9).into()),
            b'K' => Some(rgb(0x3a302c).into()),
            b'Z' => Some(accent),
            _ => None,
        };
    }
    match ch {
        b'O' => Some(rgb(0x8f2510).into()),
        b'R' => Some(rgb(0xe8592c).into()),
        b'H' => Some(rgb(0xff8e4f).into()),
        b'S' => Some(rgb(0xc63f1a).into()),
        b'C' => Some(rgb(0xffaa80).into()),
        b'W' => Some(rgb(0xfffaf5).into()),
        b'K' => Some(rgb(0x1b1512).into()),
        b'Z' => Some(accent),
        _ => None,
    }
}

/// Renders one static pixel-art frame of Ferris into a `width × height` canvas.
fn paint_frame(frame: &'static Frame, width: f32, asleep: bool, accent: Hsla) -> impl IntoElement {
    let height = width * (SPRITE_H as f32) / (SPRITE_W as f32);
    div().w(px(width)).h(px(height)).flex_none().child(
        canvas(
            move |bounds: Bounds<Pixels>, _: &mut Window, _: &mut App| bounds,
            move |bounds: Bounds<Pixels>, _: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w <= 0. || h <= 0. {
                    return;
                }
                let cell_w = w / (SPRITE_W as f32);
                let cell_h = h / (SPRITE_H as f32);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                for (row_idx, row) in frame.iter().enumerate() {
                    let bytes = row.as_bytes();
                    let y0 = (oy + (row_idx as f32) * cell_h).floor();
                    let y1 = (oy + ((row_idx + 1) as f32) * cell_h).ceil();
                    let ph = (y1 - y0).max(1.);
                    let mut col = 0;
                    while col < SPRITE_W {
                        let Some(color) = pixel_color(bytes[col], asleep, accent) else {
                            col += 1;
                            continue;
                        };
                        // Coalesce horizontal runs of identical pixels into one quad.
                        let start = col;
                        let ch = bytes[col];
                        while col < SPRITE_W && bytes[col] == ch {
                            col += 1;
                        }
                        let x0 = (ox + (start as f32) * cell_w).floor();
                        let x1 = (ox + (col as f32) * cell_w).ceil();
                        let pw = (x1 - x0).max(1.);
                        window.paint_quad(fill(
                            Bounds::new(point(px(x0), px(y0)), size(px(pw), px(ph))),
                            color,
                        ));
                    }
                }
            },
        )
        .size_full(),
    )
}

/// Static pixel-art Ferris element (no animation — used in sidebars, idle bars,
/// and inline banners).
pub fn ferris_static(pose: FerrisPose, width: f32, accent: impl Into<Hsla>) -> impl IntoElement {
    let accent = accent.into();
    let asleep = pose == FerrisPose::Asleep;
    paint_frame(frame_for_pose(pose, 0.0), width, asleep, accent)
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
    let asleep = pose == FerrisPose::Asleep;
    let height = width * (SPRITE_H as f32) / (SPRITE_W as f32);
    let anim = Animation::new(cycle_duration(pose)).repeat();
    div()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .with_animation(id, anim, move |el, delta| {
            el.child(paint_frame(
                frame_for_pose(pose, delta),
                width,
                asleep,
                accent,
            ))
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

/// Compatibility helper matching the previous mascot signature: renders static
/// pixel-art Ferris unless actively working (`Scan` / `Listen`).
pub fn ferris_glyph(
    pose: FerrisPose,
    size_px: f32,
    _color: impl Into<Hsla>,
    _accent_left_eye: bool,
    accent: impl Into<Hsla>,
) -> impl IntoElement {
    let id = match pose {
        FerrisPose::Awake => "ferris-awake",
        FerrisPose::Blink => "ferris-blink",
        FerrisPose::Asleep => "ferris-asleep",
        FerrisPose::Scan => "ferris-scan",
        FerrisPose::Listen => "ferris-listen",
    };
    ferris_when_working((id, size_px.round() as u64), pose, size_px, accent)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_FRAMES: [(&str, &Frame); 10] = [
        ("idle", &FRAME_IDLE),
        ("idle_left", &FRAME_IDLE_LEFT),
        ("idle_right", &FRAME_IDLE_RIGHT),
        ("blink", &FRAME_BLINK),
        ("scan_left", &FRAME_SCAN_LEFT),
        ("scan_right", &FRAME_SCAN_RIGHT),
        ("listen_a", &FRAME_LISTEN_A),
        ("listen_b", &FRAME_LISTEN_B),
        ("sleep_a", &FRAME_SLEEP_A),
        ("sleep_b", &FRAME_SLEEP_B),
    ];

    #[test]
    fn every_ferris_sprite_frame_is_16x12_valid_palette() {
        for (name, frame) in ALL_FRAMES {
            assert_eq!(frame.len(), SPRITE_H, "{name} height");
            for (r, row) in frame.iter().enumerate() {
                assert_eq!(
                    row.len(),
                    SPRITE_W,
                    "{name} row {r} width must be {SPRITE_W}, got {}",
                    row.len()
                );
                for ch in row.bytes() {
                    assert!(
                        matches!(
                            ch,
                            b'.' | b'O' | b'R' | b'H' | b'S' | b'C' | b'W' | b'K' | b'Z'
                        ),
                        "{name} row {r} unexpected pixel {:?}",
                        ch as char
                    );
                }
            }
        }
    }

    #[test]
    fn idle_cycle_includes_rest_steps_and_blink() {
        assert_eq!(frame_for_pose(FerrisPose::Awake, 0.10), &FRAME_IDLE);
        assert_eq!(frame_for_pose(FerrisPose::Awake, 0.35), &FRAME_IDLE_LEFT);
        assert_eq!(frame_for_pose(FerrisPose::Awake, 0.63), &FRAME_BLINK);
        assert_eq!(frame_for_pose(FerrisPose::Awake, 0.82), &FRAME_IDLE_RIGHT);
        assert_eq!(frame_for_pose(FerrisPose::Scan, 0.25), &FRAME_SCAN_LEFT);
        assert_eq!(frame_for_pose(FerrisPose::Scan, 0.75), &FRAME_SCAN_RIGHT);
        assert_eq!(frame_for_pose(FerrisPose::Listen, 0.20), &FRAME_LISTEN_A);
        assert_eq!(frame_for_pose(FerrisPose::Listen, 0.70), &FRAME_LISTEN_B);
        assert_eq!(frame_for_pose(FerrisPose::Asleep, 0.20), &FRAME_SLEEP_A);
        assert_eq!(frame_for_pose(FerrisPose::Asleep, 0.70), &FRAME_SLEEP_B);
    }

    #[test]
    fn pixel_colors_map_awake_and_asleep_palettes() {
        let accent: Hsla = rgb(0x1f56d1).into();
        for ch in [b'O', b'R', b'H', b'S', b'C', b'W', b'K', b'Z'] {
            assert!(pixel_color(ch, false, accent).is_some());
            assert!(pixel_color(ch, true, accent).is_some());
        }
        assert!(pixel_color(b'.', false, accent).is_none());
        assert!(pixel_color(b'.', true, accent).is_none());
    }
}
