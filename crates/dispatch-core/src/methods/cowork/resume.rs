//! `chat.continue`: a past chat carried on in a terminal, by Claude Code's
//! own `claude --resume`. Two programs on one chat lose what one of them
//! says, so it is never started where it already runs.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use kernel::methods::{Ctx, MethodTable, method};
use kernel::rpc::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use terminals::store::{New, Terminal};

use super::imports::{Imports, ImportsChanged, restore};
use super::pull::output;
use super::transcript::{chat, find, projects};

/// How long Claude Code has to say which chats are open.
const LIMIT: Duration = Duration::from_secs(8);
/// Hands the chat to the shell line, whatever characters its path has.
const CHAT_VAR: &str = "DISPATCH_CHAT";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContinueParams {
    /// The chat's id, from `chat.search` or `chat.imported`.
    chat: String,
    /// Carry on a copy of it, and leave the chat itself as it is.
    #[serde(default)]
    fork: bool,
}

/// A chat already open in a program Dispatch does not hold.
#[derive(Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Elsewhere {
    pid: Option<u64>,
    folder: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Continued {
    /// The terminal it goes on in. Absent when it is open elsewhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal: Option<String>,
    /// Whether that terminal was already running it.
    already: bool,
    /// Nothing was started, because the chat is open in another program.
    /// Close it there, or pass `fork`.
    #[serde(skip_serializing_if = "Option::is_none")]
    elsewhere: Option<Elsewhere>,
    /// The folder it goes on in.
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

/// Letters, digits and `-`: a chat's id, and safe as a file name.
fn id_ok(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The running program that has the chat open, in what `claude agents
/// --json` answered.
fn open_in(listed: &str, id: &str) -> Option<Elsewhere> {
    let all: Vec<Value> = serde_json::from_str(listed).ok()?;
    let a = all
        .iter()
        .find(|a| a["sessionId"] == id && a["pid"].is_u64())?;
    Some(Elsewhere {
        pid: a["pid"].as_u64(),
        folder: a["cwd"].as_str().map(str::to_owned),
    })
}

/// Where to go on: the chat's folder, else the project it was in (a
/// worktree is often gone by now), else home.
fn place(folder: Option<&str>, home: PathBuf) -> PathBuf {
    let Some(folder) = folder.map(Path::new).filter(|f| f.is_absolute()) else {
        return home;
    };
    if folder.is_dir() {
        return folder.to_owned();
    }
    folder
        .ancestors()
        .skip(1)
        .find(|a| a.join(".git").exists())
        .map_or(home, Path::to_owned)
}

/// A terminal's name for a chat: its title, in the characters one may have.
fn name(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
        if out.len() == 40 {
            break;
        }
    }
    match out.trim_matches('-') {
        "" => "past-chat".into(),
        name => name.into(),
    }
}

/// `claude` with `args`, through a login shell: the app may have started the
/// core without the person's PATH.
fn claude(args: &str) -> [String; 3] {
    let shell = std::env::var("SHELL")
        .unwrap_or_else(|_| terminals::platform::program(terminals::platform::POSIX_SH));
    [shell, "-lc".into(), format!("exec claude {args}")]
}

/// The PATH here, and where Claude Code's own installer and Homebrew put
/// programs: the app may have started the core without the person's PATH.
pub fn path_var() -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir().unwrap_or_default();
    let more = [
        home.join(".local").join("bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
    ];
    std::env::join_paths(std::env::split_paths(&path).chain(more))
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Which chats are open now, as Claude Code says. An older one that cannot
/// say leaves it unknown; none installed is an error.
fn open_now(id: &str) -> Result<Option<Elsewhere>, RpcError> {
    let [shell, flag, line] = claude("agents --json");
    let mut asked = Command::new(shell);
    asked.args([flag, line]).env("PATH", path_var());
    match output(&mut asked, LIMIT) {
        Ok(Ok(listed)) => Ok(open_in(&listed, id)),
        Ok(Err(said)) if said.contains("not found") => Err(RpcError::new(
            ErrorKind::Unavailable,
            "Claude Code is not installed on this machine",
        )),
        Ok(Err(_)) | Err(_) => Ok(None),
    }
}

/// The terminal of Dispatch's the program `pid` runs in, if it is in one.
fn held(live: &[Terminal], pid: Option<u64>) -> Option<String> {
    let mut at = u32::try_from(pid?).ok()?;
    for _ in 0..16 {
        if let Some(t) = live.iter().find(|t| t.pid == Some(at)) {
            return Some(t.id.clone());
        }
        at = terminals::platform::process(at)?.parent?;
    }
    None
}

/// Remember the terminal a chat goes on in.
fn started(ctx: &Ctx<'_>, chat: &str, terminal: &str) -> Result<(), RpcError> {
    ctx.kernel.write(|w| {
        w.conn().execute(
            "INSERT INTO chat_terminals (chat, terminal) VALUES (?1, ?2)
             ON CONFLICT(chat) DO UPDATE SET terminal = excluded.terminal",
            [chat, terminal],
        )?;
        let chats = vec![chat.to_owned()];
        w.emit("chat.importsChanged", &ImportsChanged { chats })?;
        Ok(())
    })
}

fn go_on(m: &Arc<Imports>, ctx: &Ctx<'_>, p: &ContinueParams) -> Result<Continued, RpcError> {
    let missing = || RpcError::not_found(format!("no chat `{}`", p.chat));
    if !id_ok(&p.chat) {
        return Err(missing());
    }
    let _one = m.starting.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(terminal) = ctx.kernel.read(|c| Imports::live(c, &p.chat))? {
        return Ok(Continued {
            terminal: Some(terminal),
            already: true,
            elsewhere: None,
            folder: None,
        });
    }
    let root = projects()?;
    let source = ctx.kernel.read(|c| Imports::source(c, &p.chat))?;
    let (path, at) = m
        .locate(&root, &p.chat, source.is_some())
        .ok_or_else(missing)?;
    let chat = chat(&path, at).ok_or_else(missing)?;
    if !p.fork
        && let Some(open) = open_now(&p.chat)?
    {
        // Its person may have typed `claude` in one of Dispatch's terminals.
        let ours = held(&ctx.kernel.read(terminals::store::unfinished)?, open.pid);
        if let Some(terminal) = &ours {
            started(ctx, &p.chat, terminal)?;
        }
        return Ok(Continued {
            already: ours.is_some(),
            elsewhere: ours.is_none().then_some(open),
            terminal: ours,
            folder: None,
        });
    }
    let path = match source.filter(|_| find(&root, &p.chat).is_none()) {
        Some(source) => {
            restore(&path, &source).map_err(|e| {
                RpcError::internal(format!("put the chat back for Claude Code: {e}"))
            })?;
            source
        }
        None => path,
    };
    let home = std::env::home_dir().ok_or_else(|| RpcError::internal("no home folder"))?;
    let folder = place(chat.folder.as_deref(), home)
        .to_string_lossy()
        .into_owned();
    // In its own folder Claude Code knows it by its id. Anywhere else it may
    // not, and takes the transcript itself.
    let which = if chat.folder.as_ref() == Some(&folder) {
        p.chat.clone()
    } else {
        path.to_string_lossy().into_owned()
    };
    let fork = if p.fork { " --fork-session" } else { "" };
    let new = New {
        argv: claude(&format!("--resume \"${CHAT_VAR}\"{fork}")).into(),
        cwd: folder.clone(),
        name: Some(name(&chat.title)),
        keep: false,
        parent: None,
        outlive: false,
        conversation: None,
    };
    let t = m.terminals.run(
        ctx.kernel,
        &new,
        vec![("PATH".into(), path_var()), (CHAT_VAR.into(), which)],
    )?;
    started(ctx, &p.chat, &t.id)?;
    Ok(Continued {
        terminal: Some(t.id),
        already: false,
        elsewhere: None,
        folder: Some(folder),
    })
}

pub(super) fn register(table: &mut MethodTable, imports: &Arc<Imports>) {
    let m = imports.clone();
    table.add(
        method(
            "chat.continue",
            "Carry on a past Claude Code chat in a terminal, in the folder it worked in.\n\n\
             A chat Dispatch already has open answers with its terminal, and one open in \
             another program is not started a second time: two at once lose messages. `fork` \
             carries on a copy instead.",
            move |ctx, p: ContinueParams| kernel::blocking(|| go_on(&m, ctx, &p)),
        )
        .positional(&["chat"]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_chat_is_found_in_what_claude_code_lists() {
        // As Claude Code 2.1.358 answers.
        let listed = r#"[{ "pid": 25540, "cwd": "/w/shop", "kind": "interactive",
            "startedAt": 1, "sessionId": "cd3e", "name": "shop-c2", "status": "idle" },
            { "id": "ab", "cwd": "/w", "kind": "background", "startedAt": 1,
              "sessionId": "done", "state": "working" }]"#;
        let open = open_in(listed, "cd3e").unwrap();
        assert_eq!(open.pid, Some(25540));
        assert_eq!(open.folder.as_deref(), Some("/w/shop"));
        assert_eq!(open_in(listed, "done"), None, "no program has it open");
        assert_eq!(open_in(listed, "other"), None);
        assert_eq!(open_in("usage: claude", "cd3e"), None);
    }

    #[test]
    fn a_chat_whose_worktree_is_gone_goes_on_in_its_repository() {
        let dir = tempfile::tempdir().unwrap();
        let (home, repo) = (dir.path().join("home"), dir.path().join("shop"));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("api")).unwrap();
        let at = |p: PathBuf| place(p.to_str(), home.clone());
        assert_eq!(at(repo.join("api")), repo.join("api"));
        assert_eq!(at(repo.join(".claude/worktrees/x")), repo);
        assert_eq!(at(dir.path().join("gone/deep")), home);
        assert_eq!(place(None, home.clone()), home);
        assert_eq!(place(Some("relative"), home.clone()), home);
    }

    #[test]
    fn a_terminal_is_named_for_the_chat() {
        assert_eq!(name("Fix: the login loop!"), "Fix-the-login-loop");
        assert_eq!(name("¿?"), "past-chat");
        assert!(name(&"long words ".repeat(20)).len() <= 40);
    }

    #[test]
    fn only_a_plain_id_is_a_chat() {
        assert!(id_ok("d9e2f6dd-072a-4e4d-ae8f-e0fd7b3e99ad"));
        for bad in ["", "-x", "a b", "a;b", "../a", "$(x)"] {
            assert!(!id_ok(bad), "{bad}");
        }
    }
}
