//! Reading the commands a project's files declare. Each function takes a
//! file's text and returns what it names, in file order; nothing here reads
//! the disk.

use serde_json::Value;

use crate::platform::Shell;

/// A package manager, as a lockfile or `packageManager` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Pnpm,
    Bun,
    Yarn,
    Npm,
}

impl Manager {
    /// The program that runs a package script.
    pub fn program(self) -> &'static str {
        match self {
            Manager::Pnpm => "pnpm",
            Manager::Bun => "bun",
            Manager::Yarn => "yarn",
            Manager::Npm => "npm",
        }
    }
}

/// The manager a lockfile's name belongs to.
pub fn lockfile(name: &str) -> Option<Manager> {
    match name {
        "pnpm-lock.yaml" => Some(Manager::Pnpm),
        "bun.lock" | "bun.lockb" => Some(Manager::Bun),
        "yarn.lock" => Some(Manager::Yarn),
        "package-lock.json" | "npm-shrinkwrap.json" => Some(Manager::Npm),
        _ => None,
    }
}

/// Every lockfile name, in the order a folder is checked for them.
pub const LOCKFILES: &[&str] = &[
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
    "yarn.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
];

/// The manager named by `packageManager` in a package.json (`pnpm@9.1.0`).
pub fn declared_manager(package_json: &str) -> Option<Manager> {
    let v: Value = serde_json::from_str(package_json).ok()?;
    let field = v["packageManager"].as_str()?;
    match field.split('@').next()? {
        "pnpm" => Some(Manager::Pnpm),
        "bun" => Some(Manager::Bun),
        "yarn" => Some(Manager::Yarn),
        "npm" => Some(Manager::Npm),
        _ => None,
    }
}

/// A package.json's scripts: each name and the line it stands for.
pub fn package_scripts(text: &str) -> Vec<(String, String)> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    v["scripts"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, body)| Some((name.clone(), body.as_str()?.to_owned())))
        .collect()
}

/// A justfile's public recipes. Recipes starting with `_` or marked
/// `[private]` are left out, as `just --list` leaves them out.
pub fn just_recipes(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut private = false;
    for line in text.lines() {
        if line.starts_with([' ', '\t']) || line.trim().is_empty() {
            continue;
        }
        let line = line.trim_end();
        if line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            private |= line.contains("private");
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or("");
        if ["set", "alias", "import", "mod", "export"].contains(&first) {
            private = false;
            continue;
        }
        let line = line.strip_prefix('@').unwrap_or(line);
        let (name, rest) = leading_name(line);
        let rest = rest.trim_start();
        let recipe = !name.is_empty()
            && !rest.starts_with(":=")
            && (rest.starts_with(':')
                || (rest.contains(':')
                    && rest.starts_with(|c: char| {
                        c.is_ascii_alphabetic() || matches!(c, '_' | '*' | '+' | '$')
                    })));
        if recipe && !private && !name.starts_with('_') && !out.iter().any(|n| n == name) {
            out.push(name.to_owned());
        }
        private = false;
    }
    out
}

/// The identifier at the start of `line` (letters, digits, `_` and `-`,
/// not starting with a digit or `-`), and what follows it.
fn leading_name(line: &str) -> (&str, &str) {
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(line.len());
    let name = &line[..end];
    if name.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        return ("", line);
    }
    (name, &line[end..])
}

/// A Makefile's named targets: rule targets that are plain words, not
/// files (`build`, not `out/app.o`), patterns or special targets.
pub fn make_targets(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut continued = false;
    let mut in_define = false;
    for line in text.lines() {
        let was_continued = continued;
        continued = line.ends_with('\\');
        let first = line.split_whitespace().next().unwrap_or("");
        if in_define {
            in_define = first != "endef";
            continue;
        }
        if first == "define" {
            in_define = true;
            continue;
        }
        if was_continued || line.starts_with([' ', '\t', '#']) {
            continue;
        }
        let Some((targets, after)) = line.split_once(':') else {
            continue;
        };
        if after.starts_with('=') || after.starts_with(":=") || targets.contains('=') {
            continue;
        }
        for target in targets.split_whitespace() {
            let plain = target
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if plain && !out.iter().any(|t| t == target) {
                out.push(target.to_owned());
            }
        }
    }
    out
}

/// A mise config's tasks, each with its `run` line when it has one. Tasks
/// set `hide = true` are left out.
pub fn mise_tasks(text: &str) -> Vec<(String, Option<String>)> {
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let Some(tasks) = doc.get("tasks").and_then(|t| t.as_table_like()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, task) in tasks.iter() {
        if let Some(run) = task.as_str() {
            out.push((name.to_owned(), Some(run.to_owned())));
            continue;
        }
        let Some(table) = task.as_table_like() else {
            continue;
        };
        if table.get("hide").and_then(toml_edit::Item::as_bool) == Some(true) {
            continue;
        }
        let run = table.get("run").and_then(|r| {
            r.as_str().map(str::to_owned).or_else(|| {
                let lines: Vec<&str> = r.as_array()?.iter().filter_map(|l| l.as_str()).collect();
                Some(lines.join(" && "))
            })
        });
        out.push((name.to_owned(), run));
    }
    out
}

/// A moon.yml's tasks, each with its command and arguments. Tasks marked
/// `options.internal` are left out, as moon will not run them by hand.
pub fn moon_tasks(text: &str) -> Vec<(String, Option<String>)> {
    let Ok(v) = serde_norway::from_str::<Value>(text) else {
        return Vec::new();
    };
    let words = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Array(a) => Some(
                a.iter()
                    .filter_map(|w| w.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        }
    };
    v["tasks"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, t)| t["options"]["internal"].as_bool() != Some(true))
        .map(|(name, t)| {
            let line = [words(&t["command"]), words(&t["args"])]
                .into_iter()
                .flatten()
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (name.clone(), Some(line).filter(|l| !l.is_empty()))
        })
        .collect()
}

/// `word` as one word for `shell`, or `None` when it cannot be typed there
/// safely. A POSIX shell takes any word, in single quotes when it holds
/// something the shell reads specially. `cmd` has no quoting that turns off
/// `& | < > ^ %` and `"`, so a word holding one is refused; one with spaces
/// goes in double quotes.
pub fn shell_word(word: &str, shell: Shell) -> Option<String> {
    let plain = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || "_-.:/@+=,".contains(c)
                || (shell == Shell::Cmd && c == '\\')
        });
    match shell {
        _ if plain => Some(word.to_owned()),
        Shell::Posix => Some(format!("'{}'", word.replace('\'', r"'\''"))),
        Shell::Cmd if word.contains(['&', '|', '<', '>', '^', '%', '"']) => None,
        Shell::Cmd => Some(format!("\"{word}\"")),
    }
}

/// A program at `file`, relative to the folder `shell` runs in, as a word
/// that runs it: `./scripts/x` for a POSIX shell, `.\scripts\x` for cmd.
pub fn local_program(file: &str, shell: Shell) -> Option<String> {
    match shell {
        Shell::Posix => shell_word(&format!("./{file}"), shell),
        Shell::Cmd => shell_word(&format!(".\\{}", file.replace('/', "\\")), shell),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_scripts_keep_file_order_and_skip_non_strings() {
        let got =
            package_scripts(r#"{"scripts": {"dev": "vite", "build": "vite build", "odd": 3}}"#);
        assert_eq!(
            got,
            [
                ("dev".to_owned(), "vite".to_owned()),
                ("build".to_owned(), "vite build".to_owned())
            ]
        );
        assert_eq!(package_scripts("{"), Vec::<(String, String)>::new());
        assert_eq!(
            package_scripts(r#"{"name": "x"}"#),
            Vec::<(String, String)>::new()
        );
    }

    #[test]
    fn the_manager_comes_from_a_lockfile_or_the_package_manager_field() {
        assert_eq!(lockfile("pnpm-lock.yaml"), Some(Manager::Pnpm));
        assert_eq!(lockfile("bun.lockb"), Some(Manager::Bun));
        assert_eq!(lockfile("bun.lock"), Some(Manager::Bun));
        assert_eq!(lockfile("yarn.lock"), Some(Manager::Yarn));
        assert_eq!(lockfile("package-lock.json"), Some(Manager::Npm));
        assert_eq!(lockfile("Cargo.lock"), None);
        assert_eq!(
            declared_manager(r#"{"packageManager": "yarn@4.1.0"}"#),
            Some(Manager::Yarn)
        );
        assert_eq!(declared_manager(r#"{"packageManager": "deno"}"#), None);
        assert_eq!(declared_manager("{}"), None);
    }

    #[test]
    fn just_lists_public_recipes_not_assignments_or_settings() {
        let text = "\
set shell := [\"bash\", \"-c\"]
version := \"1.0\"
alias b := build
# Build it
build:
    cargo build
@test filter='': build
    cargo test {{filter}}
_helper:
    echo hidden
[private]
secret:
    echo hidden
[group('ci')]
check *args: test
    echo {{args}}
deploy-prod target=\"x\":
    echo
build:
";
        assert_eq!(
            just_recipes(text),
            ["build", "test", "check", "deploy-prod"]
        );
    }

    #[test]
    fn make_lists_plain_targets_only() {
        let text = "\
CC := cc
FLAGS = -O2
.PHONY: build test
build: out/app.o
\t$(CC) -o app
test build-all:: build
\t./run-tests
out/app.o: src/app.c
%.o: %.c
define RECIPE
fake: target
endef
lint: \\
  other: thing
build:
";
        assert_eq!(make_targets(text), ["build", "test", "build-all", "lint"]);
    }

    #[test]
    fn mise_reads_short_and_table_tasks_and_skips_hidden_ones() {
        let text = r#"
[tools]
node = "22"

[tasks]
fmt = "cargo fmt"

[tasks.build]
run = "cargo build"

[tasks."ci:all"]
run = ["cargo fmt --check", "cargo test"]

[tasks.inner]
run = "echo"
hide = true

[tasks.deps]
depends = ["build"]
"#;
        assert_eq!(
            mise_tasks(text),
            [
                ("fmt".to_owned(), Some("cargo fmt".to_owned())),
                ("build".to_owned(), Some("cargo build".to_owned())),
                (
                    "ci:all".to_owned(),
                    Some("cargo fmt --check && cargo test".to_owned())
                ),
                ("deps".to_owned(), None),
            ]
        );
        assert_eq!(
            mise_tasks("[tools]\nnode = \"22\""),
            Vec::<(String, Option<String>)>::new()
        );
        assert_eq!(mise_tasks("[["), Vec::<(String, Option<String>)>::new());
    }

    #[test]
    fn moon_reads_tasks_with_their_commands_and_skips_internal_ones() {
        let text = "
id: web
tasks:
  build:
    command: 'vite build'
  test:
    command: [vitest, run]
    args: '--coverage'
  setup:
    command: 'echo'
    options:
      internal: true
  noop: {}
";
        assert_eq!(
            moon_tasks(text),
            [
                ("build".to_owned(), Some("vite build".to_owned())),
                ("test".to_owned(), Some("vitest run --coverage".to_owned())),
                ("noop".to_owned(), None),
            ]
        );
        assert_eq!(
            moon_tasks("tasks: ["),
            Vec::<(String, Option<String>)>::new()
        );
    }

    #[test]
    fn posix_words_are_quoted_only_when_they_need_it() {
        let w = |s| shell_word(s, Shell::Posix);
        assert_eq!(w("build:prod").as_deref(), Some("build:prod"));
        assert_eq!(w("a b").as_deref(), Some("'a b'"));
        assert_eq!(w("it's").as_deref(), Some(r"'it'\''s'"));
        assert_eq!(w("a&b|c%d").as_deref(), Some("'a&b|c%d'"));
        assert_eq!(w("").as_deref(), Some("''"));
        assert_eq!(
            local_program("scripts/run.sh", Shell::Posix).as_deref(),
            Some("./scripts/run.sh")
        );
    }

    #[test]
    fn cmd_refuses_words_with_its_metacharacters() {
        let w = |s| shell_word(s, Shell::Cmd);
        assert_eq!(w("build:prod").as_deref(), Some("build:prod"));
        assert_eq!(w("a b").as_deref(), Some("\"a b\""));
        for bad in ["a&b", "a|b", "a<b", "a>b", "a^b", "%PATH%", "a\"b"] {
            assert_eq!(w(bad), None, "{bad}");
        }
        assert_eq!(
            local_program("bin/serve.cmd", Shell::Cmd).as_deref(),
            Some(".\\bin\\serve.cmd")
        );
        assert_eq!(local_program("bin/a&b.cmd", Shell::Cmd), None);
    }
}
