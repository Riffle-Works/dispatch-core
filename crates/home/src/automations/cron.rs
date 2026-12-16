//! A cron schedule: five fields, `minute hour day-of-month month
//! day-of-week`, read in UTC. Each field is `*`, a number, a range `a-b`,
//! any of those with a step (`*/15`, `1-10/2`), or a list of them. Day of
//! week runs 0 to 7, Sunday being both 0 and 7. When both day fields are
//! restricted a day matches either, as cron has it. `@hourly`, `@daily`
//! (or `@nightly`, `@midnight`), `@weekly` and `@monthly` stand for the
//! usual lines.

use time::OffsetDateTime;

const MINUTE_MS: i64 = 60_000;
/// The furthest back a schedule looks for a minute it missed: a core off
/// for a week fires once on its return, not once per missed minute.
const LOOK_BACK_MS: i64 = 7 * 24 * 60 * MINUTE_MS;

/// A parsed schedule: each field as the set of values it allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cron {
    minute: u64,
    hour: u64,
    dom: u64,
    month: u64,
    dow: u64,
    /// Whether day-of-month and day-of-week were both restricted.
    either_day: bool,
}

/// One field's bounds and name, for parsing and for errors.
struct Field {
    name: &'static str,
    min: u32,
    max: u32,
}

const FIELDS: [Field; 5] = [
    Field {
        name: "minute",
        min: 0,
        max: 59,
    },
    Field {
        name: "hour",
        min: 0,
        max: 23,
    },
    Field {
        name: "day of month",
        min: 1,
        max: 31,
    },
    Field {
        name: "month",
        min: 1,
        max: 12,
    },
    Field {
        name: "day of week",
        min: 0,
        max: 7,
    },
];

fn number(text: &str, f: &Field) -> Result<u32, String> {
    let n: u32 = text
        .parse()
        .map_err(|_| format!("a cron {} is a number, not `{text}`", f.name))?;
    if n < f.min || n > f.max {
        return Err(format!(
            "a cron {} is {} to {}, not {n}",
            f.name, f.min, f.max
        ));
    }
    Ok(n)
}

/// One field's text as the set of values it allows.
fn field(text: &str, f: &Field) -> Result<u64, String> {
    let mut set = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step: u32 = s
                    .parse()
                    .ok()
                    .filter(|s| *s > 0)
                    .ok_or_else(|| format!("a cron {} step is a number above 0", f.name))?;
                (r, step)
            }
            None => (part, 1),
        };
        let (lo, hi) = match range {
            "*" => (f.min, f.max),
            r => {
                if let Some((a, b)) = r.split_once('-') {
                    (number(a, f)?, number(b, f)?)
                } else {
                    let n = number(r, f)?;
                    (n, if step > 1 { f.max } else { n })
                }
            }
        };
        if lo > hi {
            return Err(format!("a cron {} range runs low to high", f.name));
        }
        let mut n = lo;
        while n <= hi {
            set |= 1 << n;
            n += step;
        }
    }
    Ok(set)
}

impl Cron {
    pub fn parse(text: &str) -> Result<Cron, String> {
        let line = match text.trim() {
            "@hourly" => "0 * * * *",
            "@daily" | "@nightly" | "@midnight" => "0 0 * * *",
            "@weekly" => "0 0 * * 0",
            "@monthly" => "0 0 1 * *",
            other => other,
        };
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(
                "a cron schedule has five fields: minute hour day-of-month month day-of-week"
                    .into(),
            );
        }
        let mut sets = [0u64; 5];
        for (i, (part, f)) in parts.iter().zip(FIELDS.iter()).enumerate() {
            sets[i] = field(part, f)?;
        }
        let [minute, hour, dom, month, mut dow] = sets;
        if dow & (1 << 7) != 0 {
            dow |= 1;
        }
        Ok(Cron {
            minute,
            hour,
            dom,
            month,
            dow,
            either_day: parts[2] != "*" && parts[4] != "*",
        })
    }

    /// Whether the minute holding `ms` (since the epoch, UTC) matches.
    pub fn at(&self, ms: i64) -> bool {
        let Ok(t) = OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)) else {
            return false;
        };
        let has = |set: u64, n: u8| set & (1 << n) != 0;
        let day_of_month = has(self.dom, t.day());
        let day_of_week = has(self.dow, t.weekday().number_days_from_sunday());
        let day = if self.either_day {
            day_of_month || day_of_week
        } else {
            day_of_month && day_of_week
        };
        has(self.minute, t.minute())
            && has(self.hour, t.hour())
            && has(self.month, u8::from(t.month()))
            && day
    }

    /// Whether a matching minute began after `after_ms` and by `now_ms`:
    /// the schedule is due once, however many such minutes there were.
    pub fn due(&self, after_ms: i64, now_ms: i64) -> bool {
        let from = after_ms.max(now_ms - LOOK_BACK_MS);
        let mut minute = now_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
        while minute > from {
            if self.at(minute) {
                return true;
            }
            minute -= MINUTE_MS;
        }
        false
    }
}
