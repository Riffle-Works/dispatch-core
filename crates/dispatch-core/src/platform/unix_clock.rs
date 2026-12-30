//! The time zones a Unix system knows, for when an agent's usage resets and
//! when the morning brief comes.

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

/// The name of this machine's time zone, such as `America/Detroit`, when
/// the system keeps one: `TZ`, which `date` goes by too, or else what
/// `/etc/localtime` points to.
pub fn zone_name() -> Option<String> {
    let tz = std::env::var("TZ").ok();
    let link = std::fs::read_link("/etc/localtime").ok();
    named(tz.as_deref(), link.as_deref())
}

fn named(tz: Option<&str>, localtime: Option<&Path>) -> Option<String> {
    if let Some(tz) = tz {
        // `EST5EDT,M3.2.0,M11.1.0` and the like are rules, not names.
        let name = tz.trim_start_matches(':');
        return (!name.is_empty() && !name.contains(',')).then(|| name.to_owned());
    }
    let path = localtime?.to_str()?;
    let (_, name) = path.rsplit_once("zoneinfo/")?;
    (!name.is_empty()).then(|| name.to_owned())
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
    use std::path::Path;

    use super::{named, parse_utc_offset, utc_offset};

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

    #[test]
    fn a_zone_is_named_as_the_system_names_it() {
        let mac = Path::new("/var/db/timezone/zoneinfo/America/Detroit");
        let linux = Path::new("/usr/share/zoneinfo/Etc/UTC");
        assert_eq!(named(None, Some(mac)).as_deref(), Some("America/Detroit"));
        assert_eq!(named(None, Some(linux)).as_deref(), Some("Etc/UTC"));
        // `date` goes by TZ first, so its name does too.
        let tz = Some(":Europe/Berlin");
        assert_eq!(named(tz, Some(mac)).as_deref(), Some("Europe/Berlin"));
        assert_eq!(named(Some("EST5EDT,M3.2.0,M11.1.0"), Some(mac)), None);
        assert_eq!(named(None, Some(Path::new("/etc/local"))), None);
        assert_eq!(named(None, None), None);
    }
}
