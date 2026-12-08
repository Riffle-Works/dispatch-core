//! A project's statuses with their colour, place and description (D2):
//! `project.statuses.get` and `project.statuses.set`. They live in the
//! committed `.dispatch/config.yml` (decision 4), so git is their history;
//! `set` rewrites only the file's `statuses:` block, keeps everything else
//! (comments included), and commits nothing.
//!
//! The plan names `methods/project/statuses.rs`; `methods/project.rs` is one
//! file every lane shares, so the methods live here, in lane D's module.

use std::path::Path;

use home::model::{STATUS_TYPES, StatusModel};
use kernel::methods::{Access, Ctx, MethodTable, method};
use kernel::rpc::RpcError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::homes::project_config;
use crate::methods::task::board::Board;

/// One status as it is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StatusDef {
    pub name: String,
    /// `triage`, `backlog`, `unstarted`, `started`, `completed` or
    /// `canceled`.
    #[serde(rename = "type")]
    pub kind: String,
    /// A colour, such as `#f2c94c`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its place in the list, from 0. Given, the list is ordered by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
}

/// The statuses `config` declares, in order, each with its place.
pub fn read(config: &Value) -> Result<Vec<StatusDef>, String> {
    let model = StatusModel::from_config(config)?;
    let raw = config["statuses"].as_array().cloned().unwrap_or_default();
    let extra = |name: &str, key: &str| {
        raw.iter()
            .find(|s| s["name"].as_str() == Some(name))
            .and_then(|s| s[key].as_str())
            .map(str::to_owned)
    };
    Ok(model
        .statuses
        .iter()
        .enumerate()
        .map(|(i, s)| StatusDef {
            name: s.name.clone(),
            kind: s.kind.clone(),
            color: extra(&s.name, "color"),
            description: extra(&s.name, "description"),
            position: u32::try_from(i).ok(),
        })
        .collect())
}

/// `defs` in their order, checked: at least one, each named once (ignoring
/// case) with a known type, and every role in `roles` naming one of them.
pub fn order(mut defs: Vec<StatusDef>, roles: &Value) -> Result<Vec<StatusDef>, String> {
    if defs.is_empty() {
        return Err("a project needs at least one status".into());
    }
    defs.sort_by_key(|d| d.position.unwrap_or(u32::MAX));
    for (i, d) in defs.iter().enumerate() {
        if d.name.trim().is_empty() {
            return Err("a status needs a name".into());
        }
        if !STATUS_TYPES.contains(&d.kind.as_str()) {
            return Err(format!("status `{}` has unknown type `{}`", d.name, d.kind));
        }
        if defs[..i]
            .iter()
            .any(|o| o.name.eq_ignore_ascii_case(&d.name))
        {
            return Err(format!("two statuses are named `{}`", d.name));
        }
    }
    for (role, name) in roles.as_object().into_iter().flatten() {
        if let Some(name) = name.as_str()
            && !defs.iter().any(|d| d.name == name)
        {
            return Err(format!(
                "`statusRoles.{role}` is `{name}`, which would no longer be a status"
            ));
        }
    }
    for d in &mut defs {
        d.position = None;
    }
    Ok(defs)
}

/// The `statuses:` block for `defs`, as YAML. Text is written as JSON
/// strings, which YAML reads as they are.
pub fn block(defs: &[StatusDef]) -> String {
    use std::fmt::Write as _;
    let q = |s: &str| Value::from(s).to_string();
    let mut out = String::from("statuses:\n");
    for d in defs {
        let _ = write!(out, "  - name: {}\n    type: {}\n", q(&d.name), d.kind);
        if let Some(c) = &d.color {
            let _ = writeln!(out, "    color: {}", q(c));
        }
        if let Some(t) = &d.description {
            let _ = writeln!(out, "    description: {}", q(t));
        }
    }
    out
}

/// `text` with its top-level `key:` block replaced by `block` (or `block`
/// added at the end). The block runs until the next top-level key; lines
/// around it, comments included, are kept.
pub fn replace_block(text: &str, key: &str, block: &str) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let starts = |l: &str| l.strip_prefix(key).is_some_and(|r| r.starts_with(':'));
    let top_key = |l: &str| {
        let first = l.chars().next().unwrap_or(' ');
        !first.is_whitespace() && first != '#' && first != '-' && l.contains(':')
    };
    let Some(at) = lines.iter().position(|l| starts(l)) else {
        let mut out = text.to_owned();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(block);
        return out;
    };
    let end = lines[at + 1..]
        .iter()
        .position(|l| top_key(l))
        .map_or(lines.len(), |n| at + 1 + n);
    // Comments just above the next key belong to it.
    let mut keep_from = end;
    while keep_from > at + 1 && lines[keep_from - 1].starts_with('#') {
        keep_from -= 1;
    }
    let mut out: String = lines[..at].concat();
    out.push_str(block);
    out.push_str(&lines[keep_from..].concat());
    out
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetParams {
    /// The project: its id, name or folder. The CLI fills in the working
    /// directory.
    project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    project: String,
    /// Every status, in order (or with `position`). A status left out is
    /// removed, which is refused while a task is in it.
    statuses: Vec<StatusDef>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Statuses {
    /// In order; `position` is each one's place.
    statuses: Vec<StatusDef>,
    /// The file they are kept in.
    file: String,
}

fn get(ctx: &Ctx<'_>, key: &str) -> Result<Statuses, RpcError> {
    let project = Board::project_to_read(ctx, key)?;
    let path = Path::new(&project.path);
    let statuses = read(&project_config(path)?).map_err(RpcError::invalid_params)?;
    Ok(Statuses {
        statuses,
        file: config_file(path).display().to_string(),
    })
}

fn config_file(project: &Path) -> std::path::PathBuf {
    project.join(".dispatch").join("config.yml")
}

fn set(b: &Board, ctx: &Ctx<'_>, p: SetParams) -> Result<Statuses, RpcError> {
    let project = Board::project(ctx, &p.project)?;
    let path = Path::new(&project.path);
    let config = project_config(path)?;
    let defs = order(p.statuses, &config["statusRoles"]).map_err(RpcError::invalid_params)?;
    let stranded: Vec<String> = ctx.kernel.read(|conn| {
        b.read(conn, &project, |state, _| {
            Ok(state
                .tasks
                .iter()
                .filter(|(_, t)| !t.removed)
                .filter_map(|(id, t)| {
                    let s = t.value("status").and_then(Value::as_str)?;
                    (!defs.iter().any(|d| d.name == s)).then(|| format!("{id} ({s})"))
                })
                .collect())
        })
    })?;
    if !stranded.is_empty() {
        let shown: Vec<&str> = stranded.iter().take(5).map(String::as_str).collect();
        return Err(RpcError::invalid_params(format!(
            "{} task(s) are in a status this would remove: {}",
            stranded.len(),
            shown.join(", ")
        ))
        .hint("Move them to a status you keep first."));
    }
    let file = config_file(path);
    refuse_links(path)?;
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(RpcError::internal(format!("read {}: {e}", file.display()))),
    };
    let next = replace_block(&text, "statuses", &block(&defs));
    let parsed: Value = serde_norway::from_str(&next).map_err(|e| {
        RpcError::internal(format!("the new {} would not parse: {e}", file.display()))
    })?;
    read(&parsed).map_err(RpcError::invalid_params)?;
    replace_file(&file, &next)?;
    get(ctx, &project.id)
}

/// Refuse to write through a symlink: a commit could point
/// `.dispatch/config.yml` (or `.dispatch`) at any file this user owns.
fn refuse_links(project: &Path) -> Result<(), RpcError> {
    let dir = project.join(".dispatch");
    for path in [dir.clone(), dir.join("config.yml")] {
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(RpcError::invalid_params(format!(
                "{} is a symlink; edit the statuses in the file it points to",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Write `text` to `file` by renaming a new file over it, so a reader never
/// sees half a file and a symlink put there meanwhile is replaced, not
/// followed.
fn replace_file(file: &Path, text: &str) -> Result<(), RpcError> {
    use std::io::Write as _;
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)
        .map_err(|e| RpcError::internal(format!("create {}: {e}", dir.display())))?;
    let tmp = dir.join(format!(
        ".config.yml.{}",
        crate::methods::task::board::random_hex()
    ));
    let wrote = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| std::fs::rename(&tmp, file));
    wrote.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        RpcError::internal(format!("write {}: {e}", file.display()))
    })
}

pub fn register(table: &mut MethodTable, board: &Board) {
    table.add(
        method(
            "project.statuses.get",
            "The project's statuses in order, with each one's type, colour and description.",
            |ctx, p: GetParams| get(ctx, &p.project),
        )
        .cli_fills(&["project"])
        .access(Access::Session)
        .render(render),
    );
    let b = board.clone();
    table.add(
        method(
            "project.statuses.set",
            "Set the project's statuses: names, types, order, colours and descriptions.\n\n\
             Writes the `statuses:` block of `.dispatch/config.yml` and commits nothing. A \
             status a task is in cannot be removed.",
            move |ctx, p: SetParams| set(&b, ctx, p),
        )
        .cli_fills(&["project"])
        .render(render),
    );
    table.open_to_phone("project.statuses.get");
}

fn render(v: &Value) -> String {
    v["statuses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            format!(
                "{:<12} {:<10} {}",
                s["name"].as_str().unwrap_or(""),
                s["type"].as_str().unwrap_or(""),
                s["color"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def(name: &str, kind: &str) -> StatusDef {
        StatusDef {
            name: name.into(),
            kind: kind.into(),
            color: None,
            description: None,
            position: None,
        }
    }

    #[test]
    fn writing_and_rereading_keeps_order_types_and_the_rest_of_the_file() {
        let before = "# Our board\nstatuses:\n  - draft\n  - ready\n# planning settings\nplanning:\n  capacity: 3\n";
        let mut todo = def("Todo", "unstarted");
        todo.color = Some("#e2e2e2".into());
        todo.description = Some("Ready to \"pick\" up".into());
        let mut done = def("Done", "completed");
        done.position = Some(2);
        let mut doing = def("Doing", "started");
        doing.position = Some(1);
        todo.position = Some(0);
        let defs = order(vec![done, todo, doing], &Value::Null).unwrap();
        let after = replace_block(before, "statuses", &block(&defs));
        assert!(after.starts_with("# Our board\nstatuses:\n"));
        assert!(
            after.ends_with("# planning settings\nplanning:\n  capacity: 3\n"),
            "{after}"
        );
        let parsed: Value = serde_norway::from_str(&after).unwrap();
        let read_back = read(&parsed).unwrap();
        let names: Vec<(&str, &str)> = read_back
            .iter()
            .map(|d| (d.name.as_str(), d.kind.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("Todo", "unstarted"),
                ("Doing", "started"),
                ("Done", "completed")
            ]
        );
        assert_eq!(read_back[0].color.as_deref(), Some("#e2e2e2"));
        assert_eq!(
            read_back[0].description.as_deref(),
            Some("Ready to \"pick\" up")
        );
        assert_eq!(read_back[2].position, Some(2));
        assert_eq!(parsed["planning"], json!({ "capacity": 3 }));
    }

    #[test]
    fn duplicates_unknown_types_and_orphaned_roles_are_refused() {
        let dup = order(
            vec![def("Todo", "unstarted"), def("todo", "started")],
            &Value::Null,
        );
        assert!(dup.unwrap_err().contains("two statuses"));
        let odd = order(vec![def("Todo", "someday")], &Value::Null);
        assert!(odd.unwrap_err().contains("someday"));
        assert!(order(Vec::new(), &Value::Null).is_err());
        let roles = json!({ "ready": "Todo", "landed": "Shipped" });
        let orphan = order(vec![def("Todo", "unstarted")], &roles);
        assert!(orphan.unwrap_err().contains("Shipped"));
    }

    #[test]
    fn a_symlinked_config_is_never_written_through() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("victim");
        std::fs::write(&target, "keep").unwrap();
        std::fs::create_dir_all(project.path().join(".dispatch")).unwrap();
        crate::platform::symlink(&target, project.path().join(".dispatch/config.yml")).unwrap();
        assert!(refuse_links(project.path()).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn a_file_without_statuses_gets_them_at_the_end() {
        assert_eq!(
            replace_block("planning:\n  capacity: 3", "statuses", "statuses: []\n"),
            "planning:\n  capacity: 3\nstatuses: []\n"
        );
        assert_eq!(
            replace_block("", "statuses", "statuses: []\n"),
            "statuses: []\n"
        );
        // A key that merely starts with the name is not the block.
        assert_eq!(
            replace_block("statusRoles:\n  ready: a\n", "statuses", "statuses: []\n"),
            "statusRoles:\n  ready: a\nstatuses: []\n"
        );
    }
}
