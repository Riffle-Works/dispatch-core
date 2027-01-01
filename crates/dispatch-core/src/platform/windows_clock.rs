//! The time zones Windows knows, by the names everything else uses
//! (`America/Detroit`), from the ICU it ships since Windows 10 1903.

#![allow(unsafe_code)] // ICU's calendar calls.

use windows_sys::Win32::Globalization::{
    U_ZERO_ERROR, UCAL_DST_OFFSET, UCAL_GREGORIAN, UCAL_ZONE_OFFSET, ucal_close, ucal_get,
    ucal_getCanonicalTimeZoneID, ucal_getDefaultTimeZone, ucal_open,
};

/// Longer than any zone's name.
const NAME: usize = 128;

/// The offset from UTC now, in seconds, of the time zone `zone` names, or of
/// this machine's own; `None` when Windows does not know the zone.
pub fn utc_offset(zone: Option<&str>) -> Option<i32> {
    let id: Vec<u16> = match zone {
        Some(zone) => canonical(zone)?,
        None => default_zone()?,
    };
    let len = i32::try_from(id.len()).ok()?;
    let mut status = U_ZERO_ERROR;
    // SAFETY: `id` has `len` units; a null locale is the default one.
    let calendar = unsafe {
        ucal_open(
            id.as_ptr(),
            len,
            std::ptr::null(),
            UCAL_GREGORIAN,
            &raw mut status,
        )
    };
    if status > U_ZERO_ERROR || calendar.is_null() {
        return None;
    }
    // SAFETY: `calendar` was just opened, set to now, and is closed once.
    let ms = unsafe {
        let ms = ucal_get(
            calendar.cast_const().cast(),
            UCAL_ZONE_OFFSET,
            &raw mut status,
        ) + ucal_get(
            calendar.cast_const().cast(),
            UCAL_DST_OFFSET,
            &raw mut status,
        );
        ucal_close(calendar);
        ms
    };
    (status <= U_ZERO_ERROR).then_some(ms / 1000)
}

/// The name of this machine's time zone, such as `America/Detroit`.
pub fn zone_name() -> Option<String> {
    String::from_utf16(&default_zone()?).ok()
}

fn default_zone() -> Option<Vec<u16>> {
    // SAFETY: `read` gives a buffer of the length it says.
    read(|buf, len, status| unsafe { ucal_getDefaultTimeZone(buf, len, status) })
}

/// `zone` as ICU knows it; `None` for a name it does not know.
fn canonical(zone: &str) -> Option<Vec<u16>> {
    let id: Vec<u16> = zone.encode_utf16().collect();
    let id_len = i32::try_from(id.len()).ok()?;
    let mut system = 0;
    // SAFETY: `id` has `id_len` units, and `read` gives a buffer of the
    // length it says.
    let name = read(|buf, len, status| unsafe {
        ucal_getCanonicalTimeZoneID(id.as_ptr(), id_len, buf, len, &raw mut system, status)
    })?;
    // `GMT+5` is a rule ICU reads, not a zone it has.
    (system != 0).then_some(name)
}

/// What one of ICU's calls wrote: `fill` takes a buffer, its length and a
/// status, and answers how much it wrote.
fn read(fill: impl FnOnce(*mut u16, i32, *mut i32) -> i32) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; NAME];
    let mut status = U_ZERO_ERROR;
    let len = fill(buf.as_mut_ptr(), i32::try_from(NAME).ok()?, &raw mut status);
    let len = usize::try_from(len)
        .ok()
        .filter(|l| (1..=NAME).contains(l))?;
    buf.truncate(len);
    (status <= U_ZERO_ERROR).then_some(buf)
}

#[cfg(test)]
mod tests {
    use super::{utc_offset, zone_name};

    #[test]
    fn a_zone_offset_is_read_from_windows() {
        assert_eq!(utc_offset(Some("UTC")), Some(0));
        assert_eq!(utc_offset(Some("Asia/Kolkata")), Some(5 * 3600 + 30 * 60));
        assert_eq!(utc_offset(Some("Mars/Olympus_Mons")), None);
        let here = zone_name().expect("this machine's zone");
        assert_eq!(utc_offset(None), utc_offset(Some(&here)), "{here}");
    }
}
