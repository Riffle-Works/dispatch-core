//! What the system shows of a process, read from what `ps`, `lsof`,
//! `/proc` and `sysctl` print. The reading lives with each system; the
//! parsing is here, the same everywhere, so it tests on any.

use std::path::PathBuf;

/// What the system shows of one process now. A field it could not show
/// is `None`, never a guess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    /// Its whole command line (on Windows, its image name).
    pub command: String,
    /// Its parent's pid.
    pub parent: Option<u32>,
    /// When it started, in whole seconds since the Unix epoch.
    pub started_s: Option<i64>,
    /// Its working folder.
    pub cwd: Option<PathBuf>,
}

/// Elapsed time as `ps -o etime` prints it, `[[dd-]hh:]mm:ss`, in seconds.
pub fn parse_etime(text: &str) -> Option<i64> {
    let (days, clock) = match text.split_once('-') {
        Some((d, rest)) => (d.parse::<i64>().ok()?, rest),
        None => (0, text),
    };
    let parts: Vec<i64> = clock
        .split(':')
        .map(|p| p.parse::<i64>().ok().filter(|n| *n >= 0))
        .collect::<Option<_>>()?;
    let (h, m, s) = match parts[..] {
        [m, s] => (0, m, s),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    (days >= 0).then_some(((days * 24 + h) * 60 + m) * 60 + s)
}

/// One line of `ps -o ppid=,etime=,args=`, read at `now_s`: the process
/// without its working folder, which `ps` does not show.
pub fn parse_ps(line: &str, now_s: i64) -> Option<Process> {
    let line = line.trim();
    let (ppid, rest) = line.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (etime, args) = rest.split_once(char::is_whitespace)?;
    let command = args.trim();
    if command.is_empty() {
        return None;
    }
    Some(Process {
        command: command.to_owned(),
        parent: ppid.parse().ok(),
        started_s: parse_etime(etime).map(|e| now_s - e),
        cwd: None,
    })
}

/// The working folder in what `lsof -a -d cwd -Fn -p PID` prints: the
/// line starting with `n`.
pub fn parse_lsof_cwd(text: &str) -> Option<PathBuf> {
    text.lines()
        .find_map(|l| l.strip_prefix('n'))
        .filter(|p| p.starts_with('/'))
        .map(PathBuf::from)
}

/// When the machine started, in seconds since the Unix epoch: the `btime`
/// line of `/proc/stat` (Linux), or `sysctl -n kern.boottime` (macOS),
/// `{ sec = 1765990000, usec = 1 } ...`.
pub fn parse_boot(text: &str) -> Option<i64> {
    if let Some(line) = text.lines().find_map(|l| l.strip_prefix("btime ")) {
        return line.trim().parse().ok();
    }
    let after = text.split_once("sec = ")?.1;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_times_read_as_ps_prints_them() {
        assert_eq!(parse_etime("00:05"), Some(5));
        assert_eq!(parse_etime("01:02:03"), Some(3723));
        assert_eq!(parse_etime("2-01:00:00"), Some(2 * 86_400 + 3600));
        assert_eq!(parse_etime("5"), None);
        assert_eq!(parse_etime("a:b"), None);
        assert_eq!(parse_etime("1:2:3:4"), None);
    }

    #[test]
    fn a_ps_line_reads_as_parent_start_and_command() {
        let p = parse_ps("    1    01:40 /usr/local/bin/claude -p --resume s-1", 1000).unwrap();
        assert_eq!(p.parent, Some(1));
        assert_eq!(p.started_s, Some(900));
        assert_eq!(p.command, "/usr/local/bin/claude -p --resume s-1");
        assert_eq!(p.cwd, None);
        assert_eq!(parse_ps("", 1000), None);
        assert_eq!(parse_ps("1 00:01", 1000), None, "no command");
    }

    #[test]
    fn the_working_folder_reads_from_lsof() {
        let out = "p41\nfcwd\nn/Users/me/w\n";
        assert_eq!(parse_lsof_cwd(out), Some(PathBuf::from("/Users/me/w")));
        assert_eq!(parse_lsof_cwd("p41\n"), None);
    }

    #[test]
    fn boot_time_reads_from_linux_and_macos() {
        assert_eq!(
            parse_boot("cpu 1 2\nbtime 1765990000\nprocesses 9\n"),
            Some(1_765_990_000)
        );
        assert_eq!(
            parse_boot("{ sec = 1765990000, usec = 123 } Thu Dec 17 09:00:00 2026\n"),
            Some(1_765_990_000)
        );
        assert_eq!(parse_boot("nothing"), None);
    }
}
