//! The eight Letterpress calendar colors.
//! Server colors are kept; without a color a palette color is assigned in turn.

pub use crate::theme::parse_hex_color;

/// The fixed calendar palette in the Letterpress tone (muted, readable on
/// paper). Values are 24-bit sRGB, matching `CALENDAR_PALETTE` exactly.
pub const CALENDAR_PALETTE: [u32; 8] = [
    0xC2452C, 0xB8791F, 0x3F6B4F, 0x2F6F73, 0x2F5D8A, 0x6B4A8A, 0x9C3F68, 0x57503F,
];

/// The color of a calendar: a valid server color wins, otherwise the palette
/// color for its list index (`calendarColor`).
pub fn calendar_color(color: Option<&str>, index: usize) -> u32 {
    if let Some(c) = color.and_then(parse_hex_color) {
        return c;
    }
    CALENDAR_PALETTE[index % CALENDAR_PALETTE.len()]
}

/// Color per calendar ID (list order determines the fallback color),
/// like `colorMapOf`.
pub fn color_map_of(
    calendars: &[crate::calendar_ui::types::CalendarSummary],
) -> std::collections::HashMap<i64, u32> {
    calendars
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id, calendar_color(c.color.as_deref(), i)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_entries_match_expected_hex_codes() {
        for (i, expected) in [
            "#C2452C", "#B8791F", "#3F6B4F", "#2F6F73", "#2F5D8A", "#6B4A8A", "#9C3F68", "#57503F",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(CALENDAR_PALETTE[i], parse_hex_color(expected).expect("hex"));
        }
    }

    #[test]
    fn calendar_color_prefers_valid_server_colors() {
        assert_eq!(calendar_color(Some("#a1B2c3"), 0), 0xa1b2c3);
        assert_eq!(calendar_color(Some("not-a-color"), 3), CALENDAR_PALETTE[3]);
        assert_eq!(calendar_color(Some("#12345"), 1), CALENDAR_PALETTE[1]);
        assert_eq!(calendar_color(None, 9), CALENDAR_PALETTE[1]);
        assert_eq!(calendar_color(None, 0), CALENDAR_PALETTE[0]);
    }
}
