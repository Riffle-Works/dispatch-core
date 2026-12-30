//! Keeping the core on an SSH box up with nobody connected: a systemd
//! service of the user's own, written there by `keep.sh`. Without it the
//! core starts when something first connects, so after the box restarts its
//! agents would wait for a Mac that may be closed. A Railway service needs
//! none: Railway starts it again.

use super::Step;
use super::shell::Out;

/// Fed to `sh -s` there.
pub const SCRIPT: &str = include_str!("keep.sh");

/// What the script came to: the step it was, or a note on what is left.
pub fn read(out: &Out, host: &str) -> Result<Step, String> {
    let kept = out.stdout.lines().find_map(|l| l.strip_prefix("kept="));
    match kept.map(str::trim) {
        Some("always") => Ok(Step::done(
            "keep",
            "its core starts with the box and stays up with nobody connected".into(),
        )),
        Some("while-signed-in") => Err(format!(
            "Its core stops when you sign out of `{host}`. Run \
             `sudo loginctl enable-linger \"$USER\"` there once to keep it up."
        )),
        Some("mac") => Err(format!(
            "After `{host}` restarts, its core starts again when something connects to it."
        )),
        Some(_) => Err(format!(
            "`{host}` has no systemd for your user: after it restarts, its core starts \
             again when something connects to it."
        )),
        None => Err(format!(
            "Could not set `{host}` to start its core by itself ({}): after it restarts, \
             the core starts again when something connects to it.",
            out.said()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_way_it_can_end_says_what_happens_after_a_restart() {
        let read = |stdout: &str| read(&Out::ok(stdout), "box");
        assert_eq!(read("motd\nkept=always\n").unwrap().name, "keep");
        assert!(
            read("kept=while-signed-in")
                .unwrap_err()
                .contains("enable-linger")
        );
        for other in ["kept=mac", "kept=no-systemd"] {
            assert!(read(other).unwrap_err().contains("when something connects"));
        }
        let failed = super::read(&Out::failed("disk full"), "box").unwrap_err();
        assert!(failed.contains("disk full"), "{failed}");
    }
}
