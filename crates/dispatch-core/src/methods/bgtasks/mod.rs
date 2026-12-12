//! A session's background work, as Claude Code's tasks pane shows it: the
//! shell commands it runs in the background and the subagents it starts,
//! each with its state, its output and a way to stop it. The core reads
//! them from the session's transcript, which the session's MCP names when
//! it joins (`session.transcript`); the app's Tasks pane lists them.
//!
//! Stopping a shell task signals only the processes that hold its own
//! output file open (`lsof -t`), never a match by name.

mod parse;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::process::Command;

use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use kernel::store::Migration;
use rusqlite::OptionalExtension;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use parse::BgTask;

const MIGRATIONS: &[Migration] = &[Migration {
    id: "bgtasks/0001-session-transcripts",
    sql: "CREATE TABLE session_transcripts (
            session TEXT PRIMARY KEY,
            path TEXT NOT NULL
          );",
}];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TranscriptParams {
    /// The transcript file, under `~/.claude/projects/`.
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionParams {
    pub session: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskParams {
    pub session: String,
    /// The task's id, from `session.tasks`.
    pub task: String,
    /// For `session.taskOutput`: at most this many bytes from the end (default 16000).
    #[serde(default)]
    pub bytes: Option<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Recorded {
    pub path: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TaskList {
    /// Whether the core knows where the session's transcript is.
    pub known: bool,
    /// The transcript, when known: its file name is Claude Code's session id
    /// (a side chat resumes a fork of it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    pub tasks: Vec<BgTask>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskOutput {
    pub text: String,
    /// Bytes left out before `text`.
    pub skipped: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Stopped {
    /// How many processes were signalled.
    pub signalled: usize,
}

fn projects() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude/projects"))
}

/// A transcript a session may name: a `.jsonl` file inside `~/.claude/projects`.
fn allowed(path: &Path, root: &Path) -> bool {
    path.is_absolute()
        && path.extension().is_some_and(|e| e == "jsonl")
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir))
        && path.starts_with(root)
}

/// `path` with symlinks resolved: the nearest existing ancestor canonicalized,
/// the rest (not created yet) joined back on.
fn resolve(path: &Path) -> Option<PathBuf> {
    if let Ok(p) = path.canonicalize() {
        return Some(p);
    }
    let parent = path.parent()?;
    Some(resolve(parent)?.join(path.file_name()?))
}

/// A transcript as named, if it still resolves inside `~/.claude/projects`.
fn transcript_place(path: &str) -> Option<PathBuf> {
    let root = resolve(&projects()?)?;
    let real = resolve(Path::new(path))?;
    (allowed(Path::new(path), &projects()?) && allowed(&real, &root)).then_some(real)
}

/// Where Claude Code writes task `id`'s output: `<temp>/claude-*/…/tasks/<id>.output`,
/// owned by whoever owns the transcript. Anything else a transcript names is
/// refused, so a forged transcript cannot point the core at another file.
fn output_place(file: &str, id: &str, transcript: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let real = Path::new(file).canonicalize().ok()?;
    let temps: Vec<PathBuf> = [std::env::temp_dir(), PathBuf::from("/tmp")]
        .iter()
        .filter_map(|t| t.canonicalize().ok())
        .collect();
    let under = temps.iter().find(|t| real.starts_with(t))?;
    let rest = real.strip_prefix(under).ok()?;
    let ok = rest
        .components()
        .next()
        .is_some_and(|c| c.as_os_str().to_string_lossy().starts_with("claude-"))
        && real.file_name()? == std::ffi::OsStr::new(&format!("{id}.output"))
        && real.parent()?.file_name()? == "tasks"
        && real.metadata().ok()?.uid() == transcript.metadata().ok()?.uid();
    ok.then_some(real)
}

/// The calling session's id and the hash of the key it joined with.
fn caller_session(ctx: &Ctx<'_>) -> Result<(String, Option<String>), RpcError> {
    let n = ctx
        .caller
        .session_row()
        .ok_or_else(|| RpcError::invalid_params("only a session names its own transcript"))?;
    ctx.kernel.read(|c| {
        c.query_row(
            "SELECT id, session_key FROM sessions WHERE n = ?1",
            [n],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .map_err(|err| RpcError::internal(format!("read the session: {err}")))
    })
}

fn transcript_of(ctx: &Ctx<'_>, session: &str) -> Result<Option<String>, RpcError> {
    ctx.kernel.read(|c| {
        c.query_row(
            "SELECT path FROM session_transcripts WHERE session = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()
        .map_err(|err| RpcError::internal(format!("read the transcript's place: {err}")))
    })
}

/// The processes holding `file` open: a background command's shell and
/// everything it started write to it.
fn holders(file: &str) -> Vec<i32> {
    Command::new("lsof")
        .args(["-t", "--", file])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .filter(|p: &i32| *p > 1 && *p != std::process::id().cast_signed())
                .collect()
        })
        .unwrap_or_default()
}

/// The processes whose standard output is `file`: the background command
/// itself (and its children that inherited it), not readers like a tail.
fn writers(file: &Path) -> Vec<i32> {
    Command::new("lsof")
        .args(["-t", "-a", "-d", "1", "--"])
        .arg(file)
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .filter(|p: &i32| *p > 1 && *p != std::process::id().cast_signed())
                .collect()
        })
        .unwrap_or_default()
}

fn list(ctx: &Ctx<'_>, session: &str) -> Result<TaskList, RpcError> {
    let Some(path) = transcript_of(ctx, session)? else {
        return Ok(TaskList {
            known: false,
            transcript: None,
            tasks: Vec::new(),
        });
    };
    let Some(real) = transcript_place(&path) else {
        return Ok(TaskList {
            known: false,
            transcript: None,
            tasks: Vec::new(),
        });
    };
    let text = std::fs::read_to_string(&real).unwrap_or_default();
    let mut tasks = parse::tasks(&text);
    // Keep only output files in Claude Code's own task folder.
    for t in &mut tasks {
        t.output = t
            .output
            .take()
            .and_then(|o| output_place(&o, &t.id, &real))
            .map(|o| o.to_string_lossy().into_owned());
    }
    // A command still "running" with nothing holding its output ended without
    // a notice (its session quit): say so rather than show it running forever.
    for t in tasks
        .iter_mut()
        .filter(|t| t.kind == "shell" && t.state == "running")
    {
        if t.output.as_deref().is_some_and(|o| holders(o).is_empty()) {
            t.state = "stopped".into();
        }
    }
    Ok(TaskList {
        known: true,
        transcript: Some(path),
        tasks,
    })
}

fn find(ctx: &Ctx<'_>, p: &TaskParams) -> Result<BgTask, RpcError> {
    list(ctx, &p.session)?
        .tasks
        .into_iter()
        .find(|t| t.id == p.task)
        .ok_or_else(|| {
            RpcError::not_found(format!("no task `{}` in session `{}`", p.task, p.session))
        })
}

fn output(ctx: &Ctx<'_>, p: &TaskParams) -> Result<TaskOutput, RpcError> {
    use std::io::{Read, Seek, SeekFrom};
    let t = find(ctx, p)?;
    let Some(file) = t.output else {
        return Ok(TaskOutput {
            text: String::new(),
            skipped: 0,
        });
    };
    let Ok(mut f) = std::fs::File::open(&file) else {
        return Ok(TaskOutput {
            text: String::new(),
            skipped: 0,
        });
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let want = p.bytes.unwrap_or(16_000).min(1_000_000);
    let skipped = len.saturating_sub(want);
    f.seek(SeekFrom::Start(skipped))
        .map_err(|e| RpcError::internal(e.to_string()))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| RpcError::internal(e.to_string()))?;
    Ok(TaskOutput {
        text: String::from_utf8_lossy(&buf).into_owned(),
        skipped,
    })
}

fn stop(ctx: &Ctx<'_>, p: &TaskParams) -> Result<Stopped, RpcError> {
    let t = find(ctx, p)?;
    if t.kind != "shell" {
        return Err(RpcError::new(
            ErrorKind::Conflict,
            "a subagent stops from its own session",
        ));
    }
    let Some(file) = t.output else {
        return Ok(Stopped { signalled: 0 });
    };
    let pids = writers(Path::new(&file));
    for pid in &pids {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(*pid),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
    Ok(Stopped {
        signalled: pids.len(),
    })
}

pub fn register(table: &mut MethodTable) {
    table.add_migrations(MIGRATIONS);
    table.add(method(
        "session.transcript",
        "Name your own transcript file (under `~/.claude/projects/`), so your person's Tasks \
         pane can show your background commands and subagents. The MCP does this when it joins.",
        |ctx, p: TranscriptParams| {
            let root = projects().ok_or_else(|| RpcError::internal("no HOME"))?;
            if transcript_place(&p.path).is_none() {
                return Err(RpcError::invalid_params(format!(
                    "a transcript is a .jsonl file under {}",
                    root.display()
                )));
            }
            let (me, key) = caller_session(ctx)?;
            // The file is named for the Claude Code session id this session
            // joined with: its hash is the session's key.
            let stem = Path::new(&p.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if key.is_none_or(|k| sessions::tokens::hash(stem) != k) {
                return Err(RpcError::invalid_params(
                    "a session names only its own transcript: <its Claude Code session id>.jsonl",
                ));
            }
            ctx.kernel.write(|w| {
                w.conn()
                    .execute(
                        "INSERT INTO session_transcripts (session, path) VALUES (?1, ?2)
                     ON CONFLICT(session) DO UPDATE SET path = excluded.path",
                        rusqlite::params![me, p.path],
                    )
                    .map_err(|err| {
                        RpcError::internal(format!("save the transcript's place: {err}"))
                    })
            })?;
            Ok(Recorded { path: p.path })
        },
    ));
    table.set_access("session.transcript", Access::Session);
    table.add(
        method(
            "session.tasks",
            "A session's background shell commands and subagents, with their state, from its \
             transcript. `known` is false until its MCP names the transcript.",
            |ctx, p: SessionParams| list(ctx, &p.session),
        )
        .positional(&["session"]),
    );
    table.add(
        method(
            "session.taskOutput",
            "The end of a background command's output.",
            |ctx, p: TaskParams| output(ctx, &p),
        )
        .positional(&["session", "task"]),
    );
    table.add(
        method(
            "session.taskStop",
            "Stop a session's background command: signals the processes writing its output.",
            |ctx, p: TaskParams| stop(ctx, &p),
        )
        .positional(&["session", "task"]),
    );
}

#[cfg(test)]
mod place_tests {
    use super::allowed;
    use std::path::Path;

    #[test]
    fn a_transcript_must_be_a_jsonl_under_the_projects_folder() {
        let root = Path::new("/Users/me/.claude/projects");
        assert!(allowed(
            Path::new("/Users/me/.claude/projects/-Users-me-x/abc.jsonl"),
            root
        ));
        assert!(!allowed(
            Path::new("/Users/me/.claude/projects/../../.ssh/id.jsonl"),
            root
        ));
        assert!(!allowed(Path::new("/etc/passwd"), root));
        assert!(!allowed(
            Path::new("/Users/me/.claude/projects/x/abc.json"),
            root
        ));
        assert!(!allowed(Path::new("relative/abc.jsonl"), root));
    }
}

#[cfg(test)]
mod output_tests {
    use super::output_place;

    #[test]
    fn task_output_must_be_claude_codes_own_file_for_that_task() {
        let base = std::env::temp_dir().join(format!("claude-bgtest-{}", std::process::id()));
        let tasks = base.join("proj/sess/tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let out = tasks.join("b1.output");
        std::fs::write(&out, "hi").unwrap();
        let transcript = base.join("t.jsonl");
        std::fs::write(&transcript, "").unwrap();
        let other = std::env::temp_dir().join(format!("bgtest-{}.output", std::process::id()));
        std::fs::write(&other, "secret").unwrap();
        let link = tasks.join("b2.output");
        let _ = std::os::unix::fs::symlink(&other, &link);

        let o = out.to_str().unwrap();
        assert!(output_place(o, "b1", &transcript).is_some());
        assert!(
            output_place(o, "b9", &transcript).is_none(),
            "another task's id"
        );
        assert!(output_place(other.to_str().unwrap(), "b1", &transcript).is_none());
        assert!(
            output_place(link.to_str().unwrap(), "b2", &transcript).is_none(),
            "symlink out"
        );
        assert!(output_place("/etc/passwd", "passwd", &transcript).is_none());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_file(&other);
    }
}
