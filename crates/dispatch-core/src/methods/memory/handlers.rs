//! What each memory method does once its params are read.

use std::path::Path;

use kernel::methods::Ctx;
use kernel::rpc::RpcError;
use memory::decay::Decay;
use memory::files::{INDEX_FILE, parse_entry, read_index, render_entry, render_index};
use memory::model::{Kind, Scope, Status, check_body, check_shape, check_title, sha256_hex};
use memory::rank::{Context, query_terms, rank, relevance_terms, specificity};
use memory::render::{INDEX_TOKENS, section};
use memory::rules::Op;
use memory::{Ack, Entry, NewEntry};
use serde_json::Value;

use super::place::Place;
use super::shelf::{self, entries, recall, recalls, view};
use super::types::{EntryView, Moved, SaveParams, Saved};
use crate::methods::caller::{acting_as, operator_actor};
use crate::methods::overseer::said;
use crate::methods::task::board::{Board, cid_or_new};

/// At most this many topic files are written by an export.
const EXPORT_FILES: usize = 300;

pub fn refused(why: &str, message: String) -> RpcError {
    match why {
        "not-found" => RpcError::not_found(message),
        "conflict" | "forbidden" => RpcError::conflict(message),
        _ => RpcError::invalid_params(message),
    }
}

/// Run one op and answer with what it made.
pub fn write(
    board: &Board,
    ctx: &Ctx<'_>,
    place: &Place,
    scope: Scope,
    who: (&str, &str),
    op: Op,
) -> Result<Saved, RpcError> {
    match shelf::apply(board, ctx, place, scope, who, op)? {
        Ack::Refused { why, message } => Err(refused(&why, message)),
        Ack::Done {
            outcome,
            entry,
            proposal,
        } => {
            let now = kernel::now_ms();
            let recalled = ctx.kernel.read(recalls)?;
            let entry = match entry {
                Some(id) => entries(board, ctx, place)?
                    .iter()
                    .find(|e| e.id == id)
                    .map(|e| view(place.id(), e, &recalled, now)),
                None => None,
            };
            Ok(Saved {
                outcome,
                entry,
                proposal,
            })
        }
    }
}

/// Check a lesson's values and save it.
pub fn save(board: &Board, ctx: &Ctx<'_>, place: &Place, p: SaveParams) -> Result<Saved, RpcError> {
    let scope = p.scope.unwrap_or(Scope::Team);
    let title = check_title(&p.title).map_err(RpcError::invalid_params)?;
    let body = p.body.replace("\r\n", "\n");
    check_body(&body).map_err(RpcError::invalid_params)?;
    let narrowed = if scope == Scope::Personal && p.project_only {
        Some(place.team()?.id.clone())
    } else {
        None
    };
    check_shape(
        scope,
        p.kind,
        p.milestone.as_deref(),
        &p.applies_to,
        narrowed.as_deref(),
    )
    .map_err(RpcError::invalid_params)?;
    let supersedes = match &p.supersedes {
        Some(r) if shelf::locate(board, ctx, place, r)? != scope => {
            return Err(RpcError::invalid_params(format!(
                "{r} is in the other scope"
            )));
        }
        other => other.clone(),
    };
    // An Overseer saves its person's own words, checked to be theirs, so
    // they are kept as the person's; where they said them is the origin.
    let (author, origin) = match &place.overseer {
        Some(c) if scope == Scope::Personal => {
            let line = said::check(ctx, c, &title, &body)?;
            let author = match p.author {
                Some(named) => acting_as(ctx, Some(named))?,
                None => operator_actor(),
            };
            (author, Some(format!("overseer:{}/{line}", c.id)))
        }
        _ => (acting_as(ctx, p.author)?, None),
    };
    let op = Op::Save(NewEntry {
        scope,
        kind: p.kind,
        title,
        body,
        milestone: p.milestone,
        applies_to: p.applies_to,
        project: narrowed,
        pinned: p.pinned,
        supersedes,
        origin,
    });
    let cid = cid_or_new(p.cid);
    write(board, ctx, place, scope, (&cid, &author), op)
}

/// Entries matching every word of `query`, best first. Reading them counts
/// as using them.
pub fn search(
    board: &Board,
    ctx: &Ctx<'_>,
    place: &Place,
    p: &super::types::SearchParams,
) -> Result<Vec<EntryView>, RpcError> {
    let terms = query_terms(&p.query, 32);
    let now = kernel::now_ms();
    let all = entries(board, ctx, place)?;
    let recalled = ctx.kernel.read(recalls)?;
    let wanted = |e: &Entry| {
        let hay = format!("{} {}", e.title, e.body).to_lowercase();
        p.scope.is_none_or(|s| s == e.scope)
            && p.kind.is_none_or(|k| k == e.kind)
            && terms.iter().all(|t| hay.contains(t.as_str()))
    };
    let ctx_none = Context::default();
    let candidates = all
        .iter()
        .filter(|e| wanted(e))
        .map(|e| (e, shelf::last_use(e, &recalled)));
    let views: Vec<EntryView> = rank(candidates, &ctx_none, &terms)
        .iter()
        .map(|r| view(place.id(), r.entry, &recalled, now))
        .filter(|v| v.decay == Decay::Fresh || (p.include_stale && v.decay == Decay::Stale))
        .take(p.limit.unwrap_or(10).min(50) as usize)
        .collect();
    let ids: Vec<String> = views.iter().map(|v| v.entry.id.clone()).collect();
    ctx.kernel.write(|w| recall(w.conn(), &ids, now))?;
    Ok(views)
}

/// The `## Memory` section for a task's prompt. Entries shown because they
/// match the task or sit under it count as used.
pub fn prompt(
    board: &Board,
    ctx: &Ctx<'_>,
    place: &Place,
    task: &str,
    tools: bool,
) -> Result<Option<String>, RpcError> {
    let project = place.team()?;
    let (title, body, writes, milestone) = board.read_replica(project, |log| {
        let t = log
            .state()
            .live(task)
            .ok_or_else(|| RpcError::not_found(format!("no task `{task}`")))?;
        let text = |f: &str| t.value(f).and_then(Value::as_str).unwrap_or("").to_owned();
        let writes: Vec<String> = t
            .value("writes")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let milestone = [text("milestone"), text("parent")]
            .into_iter()
            .find(|s| !s.is_empty());
        Ok((text("title"), text("body"), writes, milestone))
    })?;
    let context = Context {
        task: Some(task.to_owned()),
        milestone,
        project: Some(project.id.clone()),
    };
    let terms = relevance_terms(&title, &body, &writes);
    let now = kernel::now_ms();
    let all = entries(board, ctx, place)?;
    let recalled = ctx.kernel.read(recalls)?;
    let fresh = all
        .iter()
        .filter(|e| memory::decay::decay(e, shelf::last_use(e, &recalled), now) == Decay::Fresh);
    let ranked = rank(
        fresh.map(|e| (e, shelf::last_use(e, &recalled))),
        &context,
        &terms,
    );
    let out = section(&ranked, &context, tools, INDEX_TOKENS);
    let used: Vec<String> = ranked
        .iter()
        .filter(|r| {
            out.shown.contains(&r.entry.id) && (r.matched || specificity(r.entry, &context) >= 2)
        })
        .map(|r| r.entry.id.clone())
        .collect();
    ctx.kernel.write(|w| recall(w.conn(), &used, now))?;
    Ok(out.text)
}

/// Write the project's memory as an agent's memory folder: a topic file
/// per entry (the best 300) and a `MEMORY.md` index.
pub fn export(board: &Board, ctx: &Ctx<'_>, place: &Place, dir: &Path) -> Result<Moved, RpcError> {
    let project = place.team()?;
    let io = |e: std::io::Error| RpcError::internal(format!("{}: {e}", dir.display()));
    std::fs::create_dir_all(dir).map_err(io)?;
    let all = entries(board, ctx, place)?;
    let recalled = ctx.kernel.read(recalls)?;
    let context = Context {
        project: Some(project.id.clone()),
        ..Context::default()
    };
    let ranked = rank(
        all.iter().map(|e| (e, shelf::last_use(e, &recalled))),
        &context,
        &[],
    );
    let chosen: Vec<&Entry> = ranked.iter().take(EXPORT_FILES).map(|r| r.entry).collect();
    let (mut count, mut unchanged) = (0, 0);
    for e in &chosen {
        let path = dir.join(format!("{}.md", e.id));
        let text = render_entry(e);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            unchanged += 1;
            continue;
        }
        std::fs::write(&path, text).map_err(io)?;
        count += 1;
    }
    std::fs::write(
        dir.join(INDEX_FILE),
        render_index(&chosen, INDEX_TOKENS * 3),
    )
    .map_err(io)?;
    Ok(Moved {
        count,
        unchanged,
        dir: dir.display().to_string(),
    })
}

/// Read an agent's memory folder into personal memory. A file Dispatch
/// wrote and nobody changed is left alone; a changed one supersedes its
/// entry (a proposal, for a team entry an agent changed); a new file, or a
/// loose line of `MEMORY.md`, is a new personal entry. Idempotent.
pub fn import(
    board: &Board,
    ctx: &Ctx<'_>,
    place: &Place,
    dir: &Path,
    author: Option<String>,
) -> Result<Moved, RpcError> {
    let project = place.team()?;
    let author = acting_as(
        ctx,
        Some(author.unwrap_or_else(|| "agent:claude-code".into())),
    )?;
    let io = |e: std::io::Error| RpcError::invalid_params(format!("{}: {e}", dir.display()));
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .map_err(io)?
        .filter_map(Result::ok)
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| f.file_name().to_str().map(str::to_owned))
        .filter(|n| {
            Path::new(n)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                && n != INDEX_FILE
        })
        .collect();
    files.sort();
    let index = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap_or_default();
    let (titles, loose) = read_index(&index, &files);
    let mut items: Vec<(String, String, String, Kind, bool)> = Vec::new();
    for name in &files {
        let text = std::fs::read_to_string(dir.join(name)).map_err(io)?;
        let p = parse_entry(&text, name, titles.get(name).map(String::as_str));
        items.push((name.clone(), p.title, p.body, p.kind, p.project_only));
    }
    for line in loose {
        let origin = format!("MEMORY.md#{}", &sha256_hex(line.as_bytes())[..12]);
        items.push((origin, line, String::new(), Kind::Fact, false));
    }
    let (mut count, mut unchanged) = (0, 0);
    for (name, title, body, kind, project_only) in items {
        let all = entries(board, ctx, place)?;
        let stem = name.strip_suffix(".md").unwrap_or(&name);
        let origin = format!("claude:{name}");
        let known = all.iter().find(|e| {
            e.status == Status::Active && (e.id == stem || e.origin.as_deref() == Some(&origin))
        });
        if let Some(e) = known
            && e.title == title
            && e.body == body
        {
            unchanged += 1;
            continue;
        }
        if all
            .iter()
            .any(|e| e.origin.as_deref() == Some(&origin) && known.is_none())
        {
            unchanged += 1;
            continue;
        }
        let scope = known.map_or(Scope::Personal, |e| e.scope);
        let kind = known.map_or(kind, |e| e.kind);
        let narrowed = (scope == Scope::Personal && project_only).then(|| project.id.clone());
        let op = Op::Save(NewEntry {
            scope,
            kind,
            title,
            body,
            milestone: known.and_then(|e| e.milestone.clone()),
            applies_to: known.map(|e| e.applies_to.clone()).unwrap_or_default(),
            project: known.map_or(narrowed, |e| e.project.clone()),
            pinned: false,
            supersedes: known.map(|e| e.id.clone()),
            origin: Some(origin.clone()),
        });
        let cid = format!(
            "import/{}/{}",
            project.id,
            sha256_hex(format!("{origin}{op:?}").as_bytes())
        );
        match shelf::apply(board, ctx, place, scope, (&cid, &author), op)? {
            Ack::Done { .. } => count += 1,
            Ack::Refused { why, .. } if why == "conflict" => unchanged += 1,
            Ack::Refused { why, message } => return Err(refused(&why, message)),
        }
    }
    Ok(Moved {
        count,
        unchanged,
        dir: dir.display().to_string(),
    })
}
