//! The Windows names of time zones, which every Microsoft service knows.

/// `Windows name=IANA names`, from the Unicode CLDR (`windowsZones` with all
/// territories, and the other names of each zone from `bcp47/timezone`).
const NAMES: &str = include_str!("windows_zones.txt");

pub(super) fn windows_name(iana: &str) -> Option<&'static str> {
    if iana == "UTC" {
        return Some("UTC");
    }
    NAMES.lines().find_map(|line| {
        let (windows, names) = line.split_once('=')?;
        names.split(' ').any(|name| name == iana).then_some(windows)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::tz::{WINDOWS_ZONES, windows_to_iana};

    #[test]
    fn every_windows_name_comes_back() {
        for (windows, iana) in WINDOWS_ZONES {
            assert_eq!(windows_name(iana), Some(*windows));
        }
        for line in NAMES.lines() {
            let (windows, _) = line.split_once('=').expect("line");
            assert!(windows_to_iana(windows).is_some(), "{windows}");
        }
    }

    #[test]
    fn neighbours_share_a_name() {
        for iana in ["Europe/Vienna", "Europe/Zurich", "Europe/Berlin"] {
            assert_eq!(windows_name(iana), Some("W. Europe Standard Time"));
        }
        assert_eq!(windows_name("Asia/Calcutta"), Some("India Standard Time"));
        assert_eq!(windows_name("My/Zone"), None);
    }
}
