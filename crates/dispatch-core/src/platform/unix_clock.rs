//! The time zones a Unix system knows, for when an agent's usage resets.

use std::path::Path;
use std::process::Command;

/// The offset from UTC, in seconds, of the time zone `zone` names (such as
/// `America/New_York`), or of this machine's own; `None` when the system
/// does not know the zone.
pub fn utc_offset(zone: Option<&str>) -> Option<i32> {
    let mut date = Command::new("date");
    date.arg("+%z");
    if let Some(zone) = zone {
        let known = !zone.contains("..") && Path::new("/usr/share/zoneinfo").join(zone).is_file();
        if !known {
            return None;
        }
        date.env("TZ", zone);
    }
    let out = date.output().ok().filter(|o| o.status.success())?;
    parse_utc_offset(String::from_utf8_lossy(&out.stdout).trim())
}

/// `+0530` or `-0800`, in seconds.
fn parse_utc_offset(text: &str) -> Option<i32> {
    let (sign, digits) = match text.split_at_checked(1)? {
        ("+", d) => (1, d),
        ("-", d) => (-1, d),
        _ => return None,
    };
    if digits.len() != 4 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let hours: i32 = digits[..2].parse().ok()?;
    let minutes: i32 = digits[2..].parse().ok()?;
    Some(sign * (hours * 3600 + minutes * 60))
}

#[cfg(test)]
mod utc_offset_tests {
    use super::{parse_utc_offset, utc_offset};

    #[test]
    fn a_zone_offset_is_read_from_the_system() {
        assert_eq!(parse_utc_offset("-0800"), Some(-8 * 3600));
        assert_eq!(parse_utc_offset("+0530"), Some(5 * 3600 + 30 * 60));
        assert_eq!(parse_utc_offset("UTC"), None);
        if std::path::Path::new("/usr/share/zoneinfo/UTC").is_file() {
            assert_eq!(utc_offset(Some("UTC")), Some(0));
        }
        assert_eq!(utc_offset(Some("Mars/Olympus_Mons")), None);
        assert_eq!(utc_offset(Some("../../etc/passwd")), None);
        assert!(utc_offset(None).is_some());
    }
}
