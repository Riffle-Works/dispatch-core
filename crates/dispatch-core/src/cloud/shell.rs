//! The programs cloud setup runs (`ssh`, `railway`, `gh`), behind one seam so
//! tests answer them with a fake and never reach a real host or project.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// One program to run: its words, what to feed its stdin, where.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    pub argv: Vec<String>,
    /// Secrets go here, never in `argv`, which other users can see.
    pub stdin: Option<String>,
    pub dir: Option<PathBuf>,
}

impl Cmd {
    pub fn new(argv: &[&str]) -> Cmd {
        Cmd {
            argv: argv.iter().map(|w| (*w).to_owned()).collect(),
            ..Cmd::default()
        }
    }

    pub fn arg(mut self, word: impl Into<String>) -> Cmd {
        self.argv.push(word.into());
        self
    }

    pub fn stdin(mut self, text: impl Into<String>) -> Cmd {
        self.stdin = Some(text.into());
        self
    }

    pub fn dir(mut self, dir: PathBuf) -> Cmd {
        self.dir = Some(dir);
        self
    }
}

/// What a program did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Out {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    #[cfg(test)]
    pub fn ok(stdout: &str) -> Out {
        Out {
            ok: true,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    pub fn failed(stderr: &str) -> Out {
        Out {
            ok: false,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    /// What it said, for a person: stderr when it has any, else stdout.
    pub fn said(&self) -> String {
        let text = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        // A Rust program that panicked ends on a backtrace hint; the line
        // before it says what went wrong.
        let last = text
            .trim()
            .lines()
            .rfind(|l| !l.starts_with("note: run with `RUST_BACKTRACE") && !l.trim().is_empty())
            .unwrap_or_default();
        if text.contains("panicked at") {
            format!("it crashed ({last})")
        } else {
            last.to_owned()
        }
    }
}

/// Runs programs. The real one spawns them; tests script one.
pub trait Shell: Send + Sync + std::fmt::Debug {
    fn run(&self, cmd: &Cmd) -> Out;
}

/// Spawns each program as given, waiting for it to finish.
#[derive(Debug, Default)]
pub struct Real;

impl Shell for Real {
    fn run(&self, cmd: &Cmd) -> Out {
        let Some((program, args)) = cmd.argv.split_first() else {
            return Out::failed("nothing to run");
        };
        let mut c = Command::new(program);
        c.args(args)
            .stdin(if cmd.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &cmd.dir {
            c.current_dir(dir);
        }
        let out = crate::links::blocking(|| {
            let mut child = c.spawn()?;
            if let (Some(text), Some(mut stdin)) = (&cmd.stdin, child.stdin.take()) {
                stdin.write_all(text.as_bytes())?;
            }
            child.wait_with_output()
        });
        match out {
            Ok(o) => Out {
                ok: o.status.success(),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            },
            Err(e) => Out::failed(&format!("could not run `{program}`: {e}")),
        }
    }
}

/// `text` as one word for a POSIX shell.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_single_quotes() {
        assert_eq!(quote("a'b"), r"'a'\''b'");
        assert_eq!(quote("plain"), "'plain'");
    }

    #[test]
    fn said_prefers_the_error_and_its_last_line() {
        let out = Out {
            ok: false,
            stdout: "x".into(),
            stderr: "warning\nPermission denied (publickey).\n".into(),
        };
        assert_eq!(out.said(), "Permission denied (publickey).");
    }

    #[test]
    fn said_names_a_crash_by_its_message_not_the_backtrace_hint() {
        let out = Out {
            ok: false,
            stdout: String::new(),
            stderr: "\nthread 'main' panicked at src/commands/volume.rs:836:10:\ncalled `Option::unwrap()` on a `None` value\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n".into(),
        };
        assert_eq!(
            out.said(),
            "it crashed (called `Option::unwrap()` on a `None` value)"
        );
    }
}
