//! What a watch decides, from values: whether its params hold, whether a
//! poll fires it, how much of the output it keeps, and when firing is too
//! frequent. No processes, files or sockets.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The shortest time between polls, in seconds.
pub const MIN_EVERY_SECS: u32 = 10;
/// The time between polls when none is given.
pub const DEFAULT_EVERY_SECS: u32 = 30;
/// The longest time between polls.
pub const MAX_EVERY_SECS: u32 = 3_600;
/// How long a watch lasts when no expiry is given, in minutes.
pub const DEFAULT_EXPIRES_MINS: f64 = 60.0;
/// The longest a watch lasts: a day.
pub const MAX_EXPIRES_MINS: f64 = 24.0 * 60.0;
/// The most output one firing carries.
pub const MAX_FIRED_BYTES: usize = 2_048;
/// The longest command and title. A command is always shown whole.
pub const MAX_COMMAND: usize = 4_000;
const MAX_TITLE: usize = 120;
/// No two firings closer than this.
pub const MIN_GAP_MS: i64 = 10_000;
/// The most firings in any hour.
pub const MAX_PER_HOUR: usize = 20;
const HOUR_MS: i64 = 3_600_000;

/// When a shell watch fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Until {
    /// Once, the first time the command exits 0; then the watch ends.
    ExitZero,
    /// Whenever the command's output differs from the last poll's.
    OutputChanges,
    /// The command runs on; each new line of its output fires.
    EachLine,
}

impl Until {
    /// The rule in a few words, for a person.
    pub fn words(self) -> &'static str {
        match self {
            Until::ExitZero => "until it succeeds",
            Until::OutputChanges => "for changes",
            Until::EachLine => "for each new line",
        }
    }
}

/// What one poll of a command saw.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Poll {
    /// Its exit code; none when it was killed or timed out.
    pub exit: Option<i32>,
    pub stdout: String,
    pub timed_out: bool,
}

/// What a poll means for the watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing to tell.
    Quiet,
    /// Tell this, and keep watching.
    Fire(String),
    /// Tell this; the watch is done.
    FireAndEnd(String),
}

/// Judge a poll: `last` is the output the last poll saw, `None` before the
/// first. Answers the verdict and the output to remember.
pub fn judge(until: Until, last: Option<&str>, poll: &Poll) -> (Verdict, Option<String>) {
    match until {
        Until::ExitZero if poll.exit == Some(0) => (
            Verdict::FireAndEnd(cap(&poll.stdout)),
            Some(poll.stdout.clone()),
        ),
        Until::ExitZero => (Verdict::Quiet, Some(poll.stdout.clone())),
        Until::OutputChanges if poll.timed_out => (Verdict::Quiet, last.map(str::to_owned)),
        Until::OutputChanges => {
            let verdict = match last {
                Some(before) if before != poll.stdout => Verdict::Fire(cap(&poll.stdout)),
                _ => Verdict::Quiet,
            };
            (verdict, Some(poll.stdout.clone()))
        }
        Until::EachLine => lines(&poll.stdout),
    }
}

/// New lines from a long-lived command fire together, as one.
pub fn lines(text: &str) -> (Verdict, Option<String>) {
    let kept: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if kept.is_empty() {
        (Verdict::Quiet, None)
    } else {
        (Verdict::Fire(cap(&kept.join("\n"))), None)
    }
}

/// At most [`MAX_FIRED_BYTES`] of `text`, its end kept: the latest output
/// says the most. Cut on a character boundary.
pub fn cap(text: &str) -> String {
    end_of(text, MAX_FIRED_BYTES)
}

/// The end of `text`, at most `max` bytes, cut on a character boundary.
pub fn end_of(text: &str, max: usize) -> String {
    let text = text.trim_end();
    if text.len() <= max {
        return text.to_owned();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &text[start..])
}

/// Whether a watch that fired at `fired` (milliseconds, oldest first) may
/// fire again at `now`: never within [`MIN_GAP_MS`], and at most
/// [`MAX_PER_HOUR`] in any hour.
pub fn may_fire(fired: &[i64], now: i64) -> bool {
    let recent = fired.iter().filter(|t| now - **t < HOUR_MS).count();
    let last_ok = fired.last().is_none_or(|t| now - t >= MIN_GAP_MS);
    last_ok && recent < MAX_PER_HOUR
}

/// The firings worth remembering for [`may_fire`]: the last hour's.
pub fn recent(mut fired: Vec<i64>, now: i64) -> Vec<i64> {
    fired.retain(|t| now - *t < HOUR_MS);
    fired
}

/// Whether a watch that expires at `expires_at_ms` is over at `now`.
pub fn expired(expires_at_ms: Option<i64>, now: i64) -> bool {
    expires_at_ms.is_some_and(|at| now >= at)
}

/// How long one poll may take: its interval, at most two minutes.
pub fn poll_timeout_secs(every_secs: u32) -> u64 {
    u64::from(every_secs.min(120))
}

/// The checked numbers and words of a new watch.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub every_secs: u32,
    pub until: Until,
    pub expires_in_mins: f64,
}

/// What a new watch was given, before checking.
#[derive(Debug, Clone, Default)]
pub struct Given<'a> {
    pub title: &'a str,
    pub command: Option<&'a str>,
    pub on_run: bool,
    /// Not the person's own: a command that would show other than it runs
    /// is refused.
    pub strict: bool,
    pub every_secs: Option<u32>,
    pub until: Option<&'a str>,
    pub expires_in_mins: Option<f64>,
}

/// Refuse a watch missing what it needs, or past its limits.
pub fn check(g: &Given<'_>) -> Result<Checked, String> {
    let title = g.title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE || title.contains(['\n', '\r']) {
        return Err(format!(
            "`title` is one line of 1 to {MAX_TITLE} characters"
        ));
    }
    match (g.command, g.on_run) {
        (Some(_), true) => return Err("give `command` or `on`, not both".into()),
        (None, false) => return Err("a watch needs `command` or `on`".into()),
        (Some(c), false) if c.trim().is_empty() || c.chars().count() > MAX_COMMAND => {
            return Err(format!("`command` is 1 to {MAX_COMMAND} characters"));
        }
        (Some(c), false) if g.strict && c.contains("\\u{") => {
            return Err(
                "`command` holds `\\u{`, which reads like a hidden character shown escaped; \
                 write it another way"
                    .into(),
            );
        }
        (Some(c), false) if g.strict => {
            if let Some(bad) = c.chars().find(|&c| !shows_as_itself(c)) {
                return Err(format!(
                    "`command` holds {}, which could show other than it runs (bidi, \
                     invisible, control or private characters, or whitespace other than \
                     spaces and line breaks); write it without them",
                    bad.escape_unicode()
                ));
            }
        }
        _ => {}
    }
    let every_secs = g.every_secs.unwrap_or(DEFAULT_EVERY_SECS);
    if !(MIN_EVERY_SECS..=MAX_EVERY_SECS).contains(&every_secs) {
        return Err(format!(
            "`everySecs` is {MIN_EVERY_SECS} to {MAX_EVERY_SECS}"
        ));
    }
    let until = match g.until.unwrap_or("exit-zero") {
        "exit-zero" => Until::ExitZero,
        "output-changes" => Until::OutputChanges,
        "each-line" => Until::EachLine,
        other => {
            return Err(format!(
                "`until` is exit-zero, output-changes or each-line, not `{other}`"
            ));
        }
    };
    let expires_in_mins = g.expires_in_mins.unwrap_or(DEFAULT_EXPIRES_MINS);
    if !(expires_in_mins > 0.0 && expires_in_mins <= MAX_EXPIRES_MINS) {
        return Err(format!(
            "`expiresInMins` is more than 0 and at most {MAX_EXPIRES_MINS}"
        ));
    }
    Ok(Checked {
        every_secs,
        until,
        expires_in_mins,
    })
}

/// When a watch started at `now` expires.
pub fn expires_at(now: i64, mins: f64) -> i64 {
    let ms =
        std::time::Duration::from_secs_f64(mins.clamp(0.0, MAX_EXPIRES_MINS) * 60.0).as_millis();
    now.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX))
}

/// Default-ignorable code points (Unicode's DerivedCoreProperties): they
/// draw as nothing, so they hide text. Includes Hangul fillers and tags.
const IGNORABLE: &[(char, char)] = &[
    ('\u{00AD}', '\u{00AD}'),
    ('\u{034F}', '\u{034F}'),
    ('\u{061C}', '\u{061C}'),
    ('\u{115F}', '\u{1160}'),
    ('\u{17B4}', '\u{17B5}'),
    ('\u{180B}', '\u{180F}'),
    ('\u{200B}', '\u{200F}'),
    ('\u{202A}', '\u{202E}'),
    ('\u{2060}', '\u{206F}'),
    ('\u{3164}', '\u{3164}'),
    ('\u{FE00}', '\u{FE0F}'),
    ('\u{FEFF}', '\u{FEFF}'),
    ('\u{FFA0}', '\u{FFA0}'),
    ('\u{FFF0}', '\u{FFF8}'),
    ('\u{1BCA0}', '\u{1BCA3}'),
    ('\u{1D173}', '\u{1D17A}'),
    ('\u{E0000}', '\u{E0FFF}'),
];

/// Wholly assigned blocks of punctuation and symbols shown as they are
/// (the soft hyphen among them is caught as ignorable first).
const SHOWN: &[(char, char)] = &[
    ('\u{00A1}', '\u{00BF}'),
    ('\u{00D7}', '\u{00D7}'),
    ('\u{00F7}', '\u{00F7}'),
    ('\u{2010}', '\u{2027}'),
    ('\u{2030}', '\u{205E}'),
    ('\u{20A0}', '\u{20C0}'),
    ('\u{2190}', '\u{21FF}'),
    ('\u{2200}', '\u{22FF}'),
    ('\u{2500}', '\u{259F}'),
];

fn within(table: &[(char, char)], c: char) -> bool {
    table.iter().any(|&(lo, hi)| (lo..=hi).contains(&c))
}

/// Whether a character hides or reorders what is around it: a control
/// character (tabs and line breaks aside) or one that draws as nothing.
pub fn hides(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t') || within(IGNORABLE, c)
}

/// Whether a character shows as itself: printable ASCII, a space or line
/// break, a letter, mark or digit of any script, or a listed symbol. All
/// else (format, control, separator, private-use, unassigned, ignorable,
/// other whitespace) could show other than it runs.
fn shows_as_itself(c: char) -> bool {
    if c == ' ' || c == '\n' || c.is_ascii_graphic() {
        return true;
    }
    if c.is_ascii() || c.is_whitespace() || within(IGNORABLE, c) {
        return false;
    }
    unicode_ident::is_xid_continue(c) || within(SHOWN, c)
}

/// A command as its person reads it: every character kept, a line break
/// shown as ⏎ (then broken), and anything that could show other than it
/// runs written as `\u{…}`.
pub fn visible(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    for c in command.chars() {
        match c {
            '\n' => out.push_str("⏎\n"),
            '⏎' => out.extend(c.escape_unicode()),
            c if shows_as_itself(c) => out.push(c),
            c => out.extend(c.escape_unicode()),
        }
    }
    out
}

/// A command, whole and verbatim, in a code block no backtick in it can
/// close.
pub fn command_block(command: &str) -> String {
    let longest = command.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{}\n{fence}", visible(command))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll(exit: Option<i32>, stdout: &str) -> Poll {
        Poll {
            exit,
            stdout: stdout.into(),
            timed_out: exit.is_none(),
        }
    }

    #[test]
    fn exit_zero_fires_once_on_the_first_success() {
        let (v, _) = judge(Until::ExitZero, None, &poll(Some(1), "pending"));
        assert_eq!(v, Verdict::Quiet);
        let (v, _) = judge(Until::ExitZero, None, &poll(None, ""));
        assert_eq!(v, Verdict::Quiet, "a timeout is no success");
        let (v, _) = judge(Until::ExitZero, Some("pending"), &poll(Some(0), "green\n"));
        assert_eq!(v, Verdict::FireAndEnd("green".into()));
    }

    #[test]
    fn output_changes_fires_on_each_difference_after_the_first_poll() {
        let (v, last) = judge(Until::OutputChanges, None, &poll(Some(0), "a"));
        assert_eq!(v, Verdict::Quiet, "the first poll is the baseline");
        let (v, last) = judge(Until::OutputChanges, last.as_deref(), &poll(Some(0), "a"));
        assert_eq!(v, Verdict::Quiet);
        let (v, last) = judge(Until::OutputChanges, last.as_deref(), &poll(Some(3), "b"));
        assert_eq!(v, Verdict::Fire("b".into()));
        let (v, kept) = judge(Until::OutputChanges, last.as_deref(), &poll(None, ""));
        assert_eq!(v, Verdict::Quiet, "a timed-out poll changes nothing");
        assert_eq!(kept.as_deref(), Some("b"));
    }

    #[test]
    fn each_line_fires_new_lines_together_and_skips_blank_ones() {
        assert_eq!(lines("\n  \n").0, Verdict::Quiet);
        assert_eq!(lines("one\n\ntwo\n").0, Verdict::Fire("one\ntwo".into()));
    }

    #[test]
    fn output_is_capped_keeping_its_end_on_a_character_boundary() {
        let long = format!("{}é{}", "a".repeat(3_000), "z".repeat(2_046));
        let kept = cap(&long);
        assert!(kept.starts_with('…'), "{}", &kept[..10]);
        assert!(kept.ends_with("zz"));
        assert!(kept.len() <= MAX_FIRED_BYTES + '…'.len_utf8());
        assert_eq!(cap("short\n"), "short");
    }

    #[test]
    fn firing_is_spaced_and_capped_per_hour() {
        assert!(may_fire(&[], 0));
        assert!(!may_fire(&[1_000], 1_000 + MIN_GAP_MS - 1));
        assert!(may_fire(&[1_000], 1_000 + MIN_GAP_MS));
        let full: Vec<i64> = (0..i64::try_from(MAX_PER_HOUR).unwrap())
            .map(|i| i * MIN_GAP_MS)
            .collect();
        let now = full[full.len() - 1] + MIN_GAP_MS;
        assert!(!may_fire(&full, now), "an hour's worth already");
        assert!(may_fire(&full, HOUR_MS + now), "an hour later");
        assert_eq!(recent(vec![0, HOUR_MS], HOUR_MS + 1), vec![HOUR_MS]);
    }

    #[test]
    fn a_watch_expires_at_its_time_and_not_before() {
        let at = expires_at(1_000, 0.5);
        assert_eq!(at, 31_000);
        assert!(!expired(Some(at), at - 1));
        assert!(expired(Some(at), at));
        assert!(!expired(None, i64::MAX));
    }

    #[test]
    fn params_are_checked_with_defaults_and_bounds() {
        let ok = Given {
            title: "CI on main",
            command: Some("gh run list"),
            ..Given::default()
        };
        let c = check(&ok).unwrap();
        assert_eq!(c.every_secs, DEFAULT_EVERY_SECS);
        assert_eq!(c.until, Until::ExitZero);
        assert!((c.expires_in_mins - 60.0).abs() < f64::EPSILON);
        let fast = Given {
            every_secs: Some(5),
            ..ok.clone()
        };
        assert!(check(&fast).unwrap_err().contains("everySecs"));
        let long = Given {
            expires_in_mins: Some(MAX_EXPIRES_MINS + 1.0),
            ..ok.clone()
        };
        assert!(check(&long).is_err());
        let both = Given {
            on_run: true,
            ..ok.clone()
        };
        assert!(check(&both).is_err());
        let neither = Given {
            command: None,
            ..ok.clone()
        };
        assert!(check(&neither).is_err());
        let odd = Given {
            until: Some("forever"),
            ..ok.clone()
        };
        assert!(check(&odd).unwrap_err().contains("forever"));
        let blank = Given {
            title: " ",
            ..ok.clone()
        };
        assert!(check(&blank).is_err());
        let flipped = Given {
            command: Some("echo safe \u{202E}hs.lim\u{2028}rm -rf ~"),
            ..ok.clone()
        };
        assert!(check(&flipped).is_ok(), "the person's own runs as typed");
        let strict = Given {
            strict: true,
            ..flipped
        };
        assert!(check(&strict).unwrap_err().contains("u{202e}"));
        assert!(check(&Given { strict: true, ..ok }).is_ok());
    }

    #[test]
    fn a_command_is_shown_whole_with_nothing_hidden() {
        assert_eq!(
            visible("a\tb\nc\r\u{1b}[2J\u{200B}d⏎"),
            "a\\u{9}b⏎\nc\\u{d}\\u{1b}[2J\\u{200b}d\\u{23ce}"
        );
        // Each kind that could hide or reorder text is escaped.
        for c in [
            '\u{202E}',  // Cf, bidi
            '\u{00AD}',  // Cf, soft hyphen
            '\u{2028}',  // Zl
            '\u{2029}',  // Zp
            '\u{E000}',  // Co
            '\u{0378}',  // Cn
            '\u{3164}',  // Hangul filler
            '\u{FFA0}',  // halfwidth Hangul filler
            '\u{E0041}', // tag
            '\u{FE0F}',  // variation selector
            '\u{00A0}',  // no-break space
            '\u{3000}',  // ideographic space
            '\u{0085}',  // next line
        ] {
            assert_eq!(
                visible(&c.to_string()),
                c.escape_unicode().to_string(),
                "{c:?}"
            );
            let command = format!("echo {c}");
            let strict = Given {
                title: "t",
                command: Some(&command),
                strict: true,
                ..Given::default()
            };
            assert!(check(&strict).is_err(), "{c:?} refused");
        }
        // Backslashes show as typed; a literal escape marker is refused
        // where it could pass for a real one.
        assert_eq!(visible(r"printf 'a\tb\n'"), r"printf 'a\tb\n'");
        let faked = Given {
            title: "t",
            command: Some(r"echo \u{202e}"),
            strict: true,
            ..Given::default()
        };
        assert!(check(&faked).unwrap_err().contains(r"\u{"));
        assert!(
            check(&Given {
                strict: false,
                ..faked
            })
            .is_ok()
        );
        assert_eq!(visible("naïve 日本 ü → ±"), "naïve 日本 ü → ±");
        let fine = Given {
            title: "t",
            command: Some("grep -r 'naïve' . | sed 's/\\n//'\necho → done"),
            strict: true,
            ..Given::default()
        };
        assert!(check(&fine).is_ok());
        assert_eq!(command_block("ls"), "```\nls\n```");
        assert_eq!(command_block("echo ```hi```"), "````\necho ```hi```\n````");
        let long = format!("echo {}", "x".repeat(MAX_COMMAND - 5));
        assert!(command_block(&long).contains(&long), "never cut");
    }
}
