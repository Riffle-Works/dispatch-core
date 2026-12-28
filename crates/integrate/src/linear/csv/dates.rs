//! The day a CSV cell names, however the tracker that wrote it spells it.

use time::{Date, Month};

/// The `YYYY-MM-DD` of a cell: `2026-12-30` (with or without a time after
/// it), or a day with its month in English words, in either order: Jira's
/// `30/Dec/26 12:00 AM`, `Dec 30, 2026`, `Wed Dec 30 2026 00:00:00`. None for
/// anything else: `10/12/2026` is one day in the US and another elsewhere,
/// and guessing would be wrong for half of its readers.
pub fn day(cell: &str) -> Option<String> {
    iso(cell).or_else(|| worded(cell)).map(|d| {
        let (year, month, day) = d.to_calendar_date();
        format!("{year:04}-{:02}-{day:02}", u8::from(month))
    })
}

fn iso(cell: &str) -> Option<Date> {
    let head = cell.trim().get(..10)?;
    let mut parts = head.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if (y.len(), m.len(), d.len()) != (4, 2, 2) {
        return None;
    }
    let month = Month::try_from(m.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()
}

fn worded(cell: &str) -> Option<Date> {
    let words: Vec<&str> = cell
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let at = words.iter().position(|w| month(w).is_some())?;
    let number = |i: usize| words.get(i).and_then(|w| w.parse::<u16>().ok());
    let before = at.checked_sub(1).and_then(number);
    let (day, year_at) = match before {
        Some(day) => (day, at + 1),
        None => (number(at + 1)?, at + 2),
    };
    let year = match (words.get(year_at)?.len(), number(year_at)?) {
        (4, y) => i32::from(y),
        (2, y) => 2000 + i32::from(y),
        _ => return None,
    };
    Date::from_calendar_date(year, month(words[at])?, u8::try_from(day).ok()?).ok()
}

/// A month by its English name, whole or its first three letters.
fn month(word: &str) -> Option<Month> {
    let word = word.to_lowercase();
    (1..=12).filter_map(|n| Month::try_from(n).ok()).find(|m| {
        let name = m.to_string().to_lowercase();
        word == name || word == name[..3]
    })
}

#[cfg(test)]
mod tests {
    use super::day;

    #[test]
    fn a_day_is_read_as_trackers_write_it() {
        for cell in [
            "2026-12-30",
            "2026-12-30T10:00:00.000Z",
            "30/Dec/26 12:00 AM",
            "30/Dec/2026",
            "30 December 2026",
            "Dec 30, 2026",
            "Wed Dec 30 2026 00:00:00 GMT+0000 (GMT)",
        ] {
            assert_eq!(day(cell).as_deref(), Some("2026-12-30"), "{cell}");
        }
        assert_eq!(day("3/May/26").as_deref(), Some("2026-05-03"));
    }

    #[test]
    fn a_cell_that_is_no_day_or_could_be_two_is_not_guessed() {
        for cell in [
            "10/12/2026",
            "31/Feb/26",
            "2026-13-40",
            "Dec 2026",
            "Dec",
            "soon",
            "marching on 2 2026",
            "\u{1f319}\u{1f319}\u{1f319}",
        ] {
            assert_eq!(day(cell), None, "{cell}");
        }
    }
}
