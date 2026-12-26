//! `slot guard`: an agent hook that refuses a heavy build started outside
//! `slot run`, naming the command to run instead. It never allows or
//! rewrites a command, so the agent's own permission rules stay in charge.
//! It reads only the command: where unsure it says nothing.

use serde_json::{Value, json};

pub const USAGE: &str = "slot guard";
pub const DOC: &str = "Refuse a heavy build that does not go through `slot run`, as an agent's hook.\n\n\
    For Claude Code's `PreToolUse` event on `Bash`. Reads the hook's JSON on stdin and \
    looks at `tool_input.command`. When that starts a Cargo build or test, a `just` \
    check, an Xcode build or a Gradle build, it prints a refusal that says how to queue \
    it. Prints nothing for any other command, and never approves one.";

/// Commands that only run another one: `nice cargo test` is a `cargo test`.
const WRAPPERS: &[&str] = &["nice", "time", "env", "command", "exec"];

/// Read the hook call on stdin and print the refusal, if there is one.
pub fn run() {
    let input: Value = serde_json::from_reader(std::io::stdin()).unwrap_or_default();
    let exe = std::env::current_exe().map_or_else(
        |_| crate::commands::BIN.to_owned(),
        |exe| runner::prompt::shell_word(&exe.to_string_lossy()),
    );
    if let Some(out) = refusal(&input, &format!("{exe} slot run --")) {
        println!("{out}");
    }
}

/// The refusal for the hook call `input`, when its command is a heavy build
/// outside the queue. `slot` is what to put in front of it.
pub fn refusal(input: &Value, slot: &str) -> Option<Value> {
    if input["tool_name"] != "Bash" {
        return None;
    }
    let heavy = heavy(input["tool_input"]["command"].as_str()?)?;
    let reason = format!(
        "Heavy builds take turns on this machine. Put `{slot}` right before `{heavy}` and run \
         it again, in the background if you can: it waits for its turn, then runs the command \
         as given. If you cannot run it in the background, add `--wait 60` before the `--`; \
         exit code 75 then means it did not run and you should try again later."
    );
    Some(json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    } }))
}

/// The first heavy build `command` starts, as its program and what it does.
fn heavy(command: &str) -> Option<String> {
    simple_commands(command)
        .iter()
        .find_map(|words| heavy_words(words))
}

fn heavy_words(words: &[String]) -> Option<String> {
    let is_assignment = |w: &str| {
        w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    };
    let mut words = words
        .iter()
        .map(String::as_str)
        .skip_while(|w| is_assignment(w) || WRAPPERS.contains(w));
    let program = words.next()?;
    let name = program.rsplit('/').next()?;
    let args: Vec<&str> = words.collect();
    if args
        .iter()
        .any(|a| matches!(*a, "--help" | "-h" | "--version" | "--list" | "-list"))
    {
        return None;
    }
    let first = args
        .iter()
        .find(|a| !a.starts_with('-') && !a.starts_with('+'));
    let builds: &[&str] = match name {
        "cargo" => &["build", "test", "nextest", "clippy", "check", "bench"],
        "just" => &["check", "test", "lint"],
        "xcodebuild" => {
            let action = args
                .iter()
                .find(|a| matches!(**a, "build" | "test" | "archive" | "build-for-testing"))?;
            return Some(format!("{name} {action}"));
        }
        "gradlew" => return first.map(|task| format!("{program} {task}")),
        _ => return None,
    };
    first
        .filter(|a| builds.contains(a))
        .map(|a| format!("{name} {a}"))
}

/// The words of each simple command in `line`, split at `;`, `&`, `|` and
/// line ends outside quotes. Stops at a heredoc: what follows may be text.
fn simple_commands(line: &str) -> Vec<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '\\') => word.extend(chars.next().filter(|c| *c != '\n')),
            (None, '<') if chars.peek() == Some(&'<') => break,
            (None, ';' | '&' | '|' | '\n' | '(' | ')') => {
                end_word(&mut commands, &mut word);
                commands.push(Vec::new());
            }
            (None, c) if c.is_whitespace() => end_word(&mut commands, &mut word),
            // Anything quoted ends up here, whatever it means outside quotes.
            (_, c) => word.push(c),
        }
    }
    end_word(&mut commands, &mut word);
    commands
}

fn end_word(commands: &mut [Vec<String>], word: &mut String) {
    if !word.is_empty()
        && let Some(command) = commands.last_mut()
    {
        command.push(std::mem::take(word));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavy_builds_are_found_wherever_they_start() {
        for (command, found) in [
            ("cargo test", "cargo test"),
            ("cargo +nightly --locked build -p x", "cargo build"),
            (
                "cd /x && RUST_LOG=info nice cargo clippy | tail -5",
                "cargo clippy",
            ),
            ("~/.cargo/bin/cargo test 2>&1", "cargo test"),
            ("git status\njust check", "just check"),
            ("xcodebuild -scheme App -quiet build", "xcodebuild build"),
            ("./gradlew assembleDebug", "./gradlew assembleDebug"),
        ] {
            assert_eq!(heavy(command).as_deref(), Some(found), "{command}");
        }
    }

    #[test]
    fn queued_light_and_quoted_commands_are_left_alone() {
        for command in [
            "/usr/local/bin/dispatch-core slot run -- cargo test",
            "cd x && dispatch-core slot run --wait 60 -- just check",
            "cargo fmt --all",
            "cargo metadata",
            "cargo test --help",
            "just generate",
            "just --list",
            "xcodebuild -version",
            "git commit -m 'Fix it; cargo test passes'",
            "git commit -m \"Fix it\ncargo test passes\"",
            "grep -rn 'cargo build' .",
            "cat > run.sh <<'E'\ncargo build\nE",
            "",
        ] {
            assert_eq!(heavy(command), None, "{command}");
        }
    }

    #[test]
    fn it_refuses_with_the_queued_command_and_never_approves() {
        let call = |tool: &str, command: &str| json!({ "tool_name": tool, "tool_input": { "command": command } });
        let out = refusal(&call("Bash", "cargo test"), "dispatch-core slot run --").unwrap();
        let out = &out["hookSpecificOutput"];
        assert_eq!(out["permissionDecision"], "deny");
        let reason = out["permissionDecisionReason"].as_str().unwrap();
        assert!(reason.contains("`dispatch-core slot run --`"), "{reason}");
        assert_eq!(refusal(&call("Bash", "ls"), "s"), None);
        assert_eq!(refusal(&call("Read", "cargo test"), "s"), None);
        assert_eq!(refusal(&json!({}), "s"), None);
    }
}
