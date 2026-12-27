//! Theme colors use 24-bit sRGB.

/// A `#RRGGBB` color string parsed to 24-bit sRGB; anything else is `None`.
/// Single owner for hex-color parsing (calendar palette, signature image).
pub fn parse_hex_color(color: &str) -> Option<u32> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// The contrast of two colors after WCAG, from 1 to 21.
pub fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(color: u32) -> f64 {
    let linear = |shift: u32| {
        let channel = f64::from((color >> shift) & 255) / 255.;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Theme {
    Ferripost,
    Paper,
    Nord,
    Catppuccin,
    Contrast,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Light,
    Dark,
}

impl Mode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Palette {
    pub app: u32,
    pub pane: u32,
    pub content: u32,
    pub raised: u32,
    pub hover: u32,
    pub selected: u32,
    pub border: u32,
    pub border_strong: u32,
    pub text: u32,
    pub text2: u32,
    pub text3: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub on_accent: u32,
    pub accent_subtle: u32,
    pub unread: u32,
    pub danger: u32,
    pub danger_subtle: u32,
    pub success: u32,
    pub success_subtle: u32,
    pub warning: u32,
    pub warning_subtle: u32,
    pub flag: u32,
    pub focus: u32,
    pub ferris: u32,
    pub ferris_bg: u32,
    pub ferris_line: u32,
    pub on_ferris: u32,
}

impl Palette {
    // The source assigns the same pane token to these two native surfaces.
    pub fn sidebar(&self) -> u32 {
        self.pane
    }
    pub fn rail(&self) -> u32 {
        self.pane
    }
}

impl Theme {
    pub const ALL: [Self; 5] = [
        Self::Ferripost,
        Self::Paper,
        Self::Nord,
        Self::Catppuccin,
        Self::Contrast,
    ];
    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
    pub fn palette(self, mode: Mode) -> &'static Palette {
        match (self, mode) {
            (Self::Ferripost, Mode::Light) => &Palette {
                app: 0xf3f4f6,
                pane: 0xfbfbfc,
                content: 0xffffff,
                raised: 0xffffff,
                hover: 0xeef0f3,
                selected: 0xe3eafc,
                border: 0xe1e4e8,
                border_strong: 0x868e99,
                text: 0x16191d,
                text2: 0x454c56,
                text3: 0x5b636e,
                accent: 0x1f56d1,
                accent_hover: 0x1846b0,
                on_accent: 0xffffff,
                accent_subtle: 0xe8eefc,
                unread: 0x1f56d1,
                danger: 0xc0251a,
                danger_subtle: 0xfdecea,
                success: 0x1b7a3a,
                success_subtle: 0xe6f4ea,
                warning: 0x975a00,
                warning_subtle: 0xfdf1dc,
                flag: 0xc0251a,
                focus: 0x1f56d1,
                ferris: 0x5b3fa0,
                ferris_bg: 0xf4f0fc,
                ferris_line: 0x8a72c8,
                on_ferris: 0xffffff,
            },
            (Self::Ferripost, Mode::Dark) => &Palette {
                app: 0x0f1114,
                pane: 0x16181c,
                content: 0x1b1e22,
                raised: 0x23262b,
                hover: 0x23262c,
                selected: 0x1d2c4f,
                border: 0x2c3037,
                border_strong: 0x747d89,
                text: 0xeceef1,
                text2: 0xc2c7cf,
                text3: 0xb4bac3,
                accent: 0x8fb2ff,
                accent_hover: 0xa9c4ff,
                on_accent: 0x0f1114,
                accent_subtle: 0x1d2c4f,
                unread: 0x8fb2ff,
                danger: 0xff9e95,
                danger_subtle: 0x3a1f1e,
                success: 0x72d08d,
                success_subtle: 0x183224,
                warning: 0xf2b65c,
                warning_subtle: 0x3a2c14,
                flag: 0xff9e95,
                focus: 0x8fb2ff,
                ferris: 0xc9b8f5,
                ferris_bg: 0x2c2740,
                ferris_line: 0x8a76c4,
                on_ferris: 0x1b1e22,
            },
            (Self::Paper, Mode::Light) => &Palette {
                app: 0xebe6db,
                pane: 0xf4f1ea,
                content: 0xfdfcf8,
                raised: 0xfdfcf8,
                hover: 0xece6d9,
                selected: 0xeadcc4,
                border: 0xdad4c6,
                border_strong: 0x8a826f,
                text: 0x17150f,
                text2: 0x463f31,
                text3: 0x5a5344,
                accent: 0xa3341e,
                accent_hover: 0x862917,
                on_accent: 0xfdfcf8,
                accent_subtle: 0xf3e3d6,
                unread: 0xa3341e,
                danger: 0xa3341e,
                danger_subtle: 0xf6e0d9,
                success: 0x2f6b3a,
                success_subtle: 0xe3eedf,
                warning: 0x8a5a00,
                warning_subtle: 0xf5ead2,
                flag: 0xa3341e,
                focus: 0xa3341e,
                ferris: 0x6a3f8a,
                ferris_bg: 0xf3ecf3,
                ferris_line: 0x8d6aa6,
                on_ferris: 0xffffff,
            },
            (Self::Paper, Mode::Dark) => &Palette {
                app: 0x121009,
                pane: 0x17150f,
                content: 0x1e1b15,
                raised: 0x26221b,
                hover: 0x26221b,
                selected: 0x3b3024,
                border: 0x3a352b,
                border_strong: 0x857c6c,
                text: 0xefe9dc,
                text2: 0xd3cab7,
                text3: 0xc8bfad,
                accent: 0xf19f87,
                accent_hover: 0xf6b6a3,
                on_accent: 0x17150f,
                accent_subtle: 0x3a261d,
                unread: 0xf19f87,
                danger: 0xf19f87,
                danger_subtle: 0x3a2419,
                success: 0x93cc9e,
                success_subtle: 0x1f2e21,
                warning: 0xe6bb6a,
                warning_subtle: 0x352a15,
                flag: 0xf19f87,
                focus: 0xf19f87,
                ferris: 0xdcbde9,
                ferris_bg: 0x30252f,
                ferris_line: 0x9a78b3,
                on_ferris: 0x1e1b15,
            },
            (Self::Nord, Mode::Light) => &Palette {
                app: 0xe5e9f0,
                pane: 0xeceff4,
                content: 0xf8f9fb,
                raised: 0xffffff,
                hover: 0xe2e7ef,
                selected: 0xd8e2ef,
                border: 0xd8dee9,
                border_strong: 0x7b8698,
                text: 0x2e3440,
                text2: 0x3b4252,
                text3: 0x4c566a,
                accent: 0x3f5f88,
                accent_hover: 0x334f73,
                on_accent: 0xffffff,
                accent_subtle: 0xdde6f1,
                unread: 0x5e81ac,
                danger: 0xa6434d,
                danger_subtle: 0xf4e3e5,
                success: 0x4e6b37,
                success_subtle: 0xe5eedd,
                warning: 0x86621a,
                warning_subtle: 0xf5ecd6,
                flag: 0xa6434d,
                focus: 0x5e81ac,
                ferris: 0x7a4f74,
                ferris_bg: 0xf5eff4,
                ferris_line: 0xa27d9c,
                on_ferris: 0xffffff,
            },
            (Self::Nord, Mode::Dark) => &Palette {
                app: 0x242933,
                pane: 0x2e3440,
                content: 0x323846,
                raised: 0x3b4252,
                hover: 0x3b4252,
                selected: 0x3e4a5c,
                border: 0x3b4252,
                border_strong: 0x8c97ae,
                text: 0xeceff4,
                text2: 0xd8dee9,
                text3: 0xc5ccd8,
                accent: 0x96cad8,
                accent_hover: 0xb0d8e3,
                on_accent: 0x2e3440,
                accent_subtle: 0x3a4a5a,
                unread: 0x88c0d0,
                danger: 0xeba7ad,
                danger_subtle: 0x4a3640,
                success: 0xb4cba0,
                success_subtle: 0x36443a,
                warning: 0xebcb8b,
                warning_subtle: 0x4a4535,
                flag: 0xeba7ad,
                focus: 0x88c0d0,
                ferris: 0xd7b9d1,
                ferris_bg: 0x463f53,
                ferris_line: 0xb48ead,
                on_ferris: 0x323846,
            },
            (Self::Catppuccin, Mode::Light) => &Palette {
                app: 0xe6e9ef,
                pane: 0xeff1f5,
                content: 0xfbfbfd,
                raised: 0xffffff,
                hover: 0xe6e9ef,
                selected: 0xe4e8f8,
                border: 0xccd0da,
                border_strong: 0x7c7f93,
                text: 0x4c4f69,
                text2: 0x5c5f77,
                text3: 0x5c5f77,
                accent: 0x1a58dc,
                accent_hover: 0x1448b8,
                on_accent: 0xffffff,
                accent_subtle: 0xe3e9fb,
                unread: 0x8839ef,
                danger: 0xc50d35,
                danger_subtle: 0xf7e0e5,
                success: 0x2c701d,
                success_subtle: 0xe2efdc,
                warning: 0x8c5008,
                warning_subtle: 0xf8ebd7,
                flag: 0xc50d35,
                focus: 0x1e66f5,
                ferris: 0x7027d6,
                ferris_bg: 0xf2ecfd,
                ferris_line: 0x8839ef,
                on_ferris: 0xffffff,
            },
            (Self::Catppuccin, Mode::Dark) => &Palette {
                app: 0x11111b,
                pane: 0x181825,
                content: 0x1e1e2e,
                raised: 0x313244,
                hover: 0x313244,
                selected: 0x363a58,
                border: 0x313244,
                border_strong: 0x7f849c,
                text: 0xcdd6f4,
                text2: 0xbac2de,
                text3: 0xbac2de,
                accent: 0xa3c3fb,
                accent_hover: 0xb8d1fc,
                on_accent: 0x11111b,
                accent_subtle: 0x2a3350,
                unread: 0xcba6f7,
                danger: 0xf6a5bb,
                danger_subtle: 0x3f2530,
                success: 0xa6e3a1,
                success_subtle: 0x25352a,
                warning: 0xf9e2af,
                warning_subtle: 0x3d3828,
                flag: 0xf6a5bb,
                focus: 0x89b4fa,
                ferris: 0xcba6f7,
                ferris_bg: 0x3a3150,
                ferris_line: 0x9a7cc9,
                on_ferris: 0x1e1e2e,
            },
            (Self::Contrast, Mode::Light) => &Palette {
                app: 0xffffff,
                pane: 0xffffff,
                content: 0xffffff,
                raised: 0xffffff,
                hover: 0xe8e8e8,
                selected: 0xd6e2ff,
                border: 0x595959,
                border_strong: 0x000000,
                text: 0x000000,
                text2: 0x1a1a1a,
                text3: 0x333333,
                accent: 0x0033b3,
                accent_hover: 0x002480,
                on_accent: 0xffffff,
                accent_subtle: 0xd6e2ff,
                unread: 0x0033b3,
                danger: 0x8a0008,
                danger_subtle: 0xffe0e0,
                success: 0x004d15,
                success_subtle: 0xd9f2df,
                warning: 0x5c3400,
                warning_subtle: 0xffefcc,
                flag: 0x8a0008,
                focus: 0x000000,
                ferris: 0x4b0099,
                ferris_bg: 0xf3eaff,
                ferris_line: 0x4b0099,
                on_ferris: 0xffffff,
            },
            (Self::Contrast, Mode::Dark) => &Palette {
                app: 0x000000,
                pane: 0x000000,
                content: 0x000000,
                raised: 0x0d0d0d,
                hover: 0x1f1f1f,
                selected: 0x1a2f66,
                border: 0x8c8c8c,
                border_strong: 0xffffff,
                text: 0xffffff,
                text2: 0xf0f0f0,
                text3: 0xd9d9d9,
                accent: 0x9ec1ff,
                accent_hover: 0xc2d7ff,
                on_accent: 0x000000,
                accent_subtle: 0x1a2f66,
                unread: 0xffe14d,
                danger: 0xff9d9d,
                danger_subtle: 0x3d0000,
                success: 0x7deb98,
                success_subtle: 0x00290c,
                warning: 0xffd166,
                warning_subtle: 0x332500,
                flag: 0xff9d9d,
                focus: 0xffe14d,
                ferris: 0xe0c8ff,
                ferris_bg: 0x1e0f33,
                ferris_line: 0xc9a6ff,
                on_ferris: 0x000000,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_ten_palettes_have_valid_24bit_srgb_and_pane_roles() {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let p = theme.palette(mode);
                for color in [
                    p.app,
                    p.pane,
                    p.content,
                    p.raised,
                    p.hover,
                    p.selected,
                    p.border,
                    p.border_strong,
                    p.text,
                    p.text2,
                    p.text3,
                    p.accent,
                    p.accent_hover,
                    p.on_accent,
                    p.accent_subtle,
                    p.unread,
                    p.danger,
                    p.danger_subtle,
                    p.success,
                    p.success_subtle,
                    p.warning,
                    p.warning_subtle,
                    p.flag,
                    p.focus,
                    p.ferris,
                    p.ferris_bg,
                    p.ferris_line,
                    p.on_ferris,
                ] {
                    assert!(
                        color <= 0xffffff,
                        "{theme:?} {mode:?} out-of-range sRGB #{color:x}"
                    );
                }
                assert_eq!(p.sidebar(), p.pane);
                assert_eq!(p.rail(), p.pane);
            }
        }
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;
    #[test]
    fn text_and_focus_meet_wcag_contrast_on_workspace_surfaces() {
        for theme in Theme::ALL {
            for mode in [Mode::Light, Mode::Dark] {
                let p = theme.palette(mode);
                let check = |fg, bg, minimum| {
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= minimum,
                        "{theme:?} {mode:?} #{fg:06x} on #{bg:06x} has contrast {ratio}"
                    );
                };
                for bg in [p.app, p.pane, p.content, p.raised] {
                    for fg in [p.text, p.text2, p.text3] {
                        check(fg, bg, 4.5);
                    }
                    check(p.focus, bg, 3.);
                }
                check(p.on_accent, p.accent, 4.5);
            }
        }
    }
}
