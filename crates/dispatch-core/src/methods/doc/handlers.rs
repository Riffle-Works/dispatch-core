//! What each doc method does once its params are read: values are checked
//! here (admission), then handed to the `docs` rules through `shelf`.

use std::fmt::Write as _;

use docs::model::{self, Scope, Status};
use docs::rules::{NewDoc, Op};
use docs::sections::{outline, resolve};
use docs::{Ack, Library, Refusal, Rel};
use kernel::methods::Ctx;
use kernel::rpc::RpcError;

use super::shelf::{self, locate};
use super::types::{DocSaved, DocView, ProposalInfo, RevisionInfo, summary};
use crate::methods::caller::{acting_as, principal};
use crate::methods::project::Project;
use crate::methods::task::board::{Board, cid_or_new};

/// A refusal as the caller sees it.
pub fn refused(refusal: Refusal) -> RpcError {
    match refusal {
        Refusal::NotFound { what } => {
            RpcError::not_found(format!("no {what}")).hint("Run `dispatch-core doc list`.")
        }
        Refusal::Invalid { message } => RpcError::invalid_params(message),
        Refusal::Forbidden { message } => RpcError::conflict(message),
        Refusal::Conflict {
            message,
            head,
            hunks,
            ..
        } => {
            let mut text = format!("{message}.");
            for h in &hunks {
                let _ = write!(
                    text,
                    "\n@@ line {} @@\n--- base\n{}--- head\n{}--- yours\n{}",
                    h.line,
                    h.base.concat(),
                    h.head.concat(),
                    h.mine.concat()
                );
            }
            RpcError::conflict(text).hint(format!(
                "Read the doc again (`doc get`), then edit with ops or save against rev {head}."
            ))
        }
    }
}

/// Run one op and turn its answer into a result.
pub fn write(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    scope: Scope,
    who: (&str, &str),
    op: Op,
) -> Result<DocSaved, RpcError> {
    match shelf::apply(board, ctx, project, scope, who, op)? {
        Ack::Refused(r) => Err(refused(r)),
        Ack::Done {
            doc,
            outcome,
            proposal,
            mine,
            since,
            reason,
            ..
        } => {
            let summary = shelf::read(board, ctx, project, scope, |lib| {
                lib.docs
                    .get(&doc)
                    .map(|d| summary(&project.id, d))
                    .ok_or_else(|| RpcError::not_found(format!("doc `{doc}` was deleted")))
            });
            let Ok(doc) = summary else {
                return Err(RpcError::not_found(format!("doc `{doc}` is gone")));
            };
            let mut doc = [doc];
            shelf::mark(ctx, project, &mut doc)?;
            let [doc] = doc;
            Ok(DocSaved {
                doc,
                outcome,
                proposal,
                mine,
                since,
                reason,
            })
        }
    }
}

/// Write to whichever scope the reference names.
pub fn write_ref(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    reference: &str,
    who: (Option<String>, Option<String>),
    op: Op,
) -> Result<DocSaved, RpcError> {
    let scope = locate(board, ctx, project, reference)?;
    let (cid, author) = (cid_or_new(who.0), acting_as(ctx, who.1)?);
    write(board, ctx, project, scope, (&cid, &author), op)
}

/// Check a new doc's values and create it.
pub fn create(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    p: super::types::CreateParams,
) -> Result<DocSaved, RpcError> {
    let title = model::check_title(&p.title).map_err(RpcError::invalid_params)?;
    let body = model::normalize(&p.body);
    model::check_body(&body).map_err(RpcError::invalid_params)?;
    if let Some(slug) = &p.slug {
        model::check_slug(slug).map_err(RpcError::invalid_params)?;
    }
    let scope = match (&p.scope, &p.parent) {
        (Some(s), _) => *s,
        (None, Some(parent)) => locate(board, ctx, project, parent)?,
        (None, None) => Scope::Team,
    };
    let op = Op::Create(NewDoc {
        slug: p.slug,
        title,
        body,
        scope,
        links: p.links,
        origin: None,
        parent: p.parent,
    });
    let (cid, author) = (cid_or_new(p.cid), acting_as(ctx, p.author)?);
    write(board, ctx, project, scope, (&cid, &author), op)
}

/// A doc read whole, at a revision, or one section of it.
pub fn get(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    p: &super::types::GetParams,
) -> Result<DocView, RpcError> {
    let (reference, anchor) = match p.doc.split_once('#') {
        Some((r, a)) => (r, Some(format!("#{a}"))),
        None => (p.doc.as_str(), None),
    };
    let section_ref = p.section.clone().or(anchor);
    let scope = locate(board, ctx, project, reference)?;
    let mut view = shelf::read(board, ctx, project, scope, |lib| {
        let doc = lib.resolve(reference).ok_or_else(|| {
            refused(Refusal::NotFound {
                what: format!("doc `{reference}`"),
            })
        })?;
        let (title, body, rev) = match &p.rev {
            None => (
                doc.head().title.as_str(),
                doc.head().body.as_str(),
                Some(doc.head().n),
            ),
            Some(r) => match r.parse::<u32>().ok().and_then(|n| doc.revision(n)) {
                Some(rev) => (rev.title.as_str(), rev.body.as_str(), Some(rev.n)),
                None => doc.find(r).ok_or_else(|| {
                    RpcError::not_found(format!("{} has no revision `{r}`", doc.handle()))
                })?,
            },
        };
        let sections = outline(body);
        let (text, section) = match &section_ref {
            Some(name) => {
                let s = resolve(&sections, name).map_err(RpcError::not_found)?;
                (body[s.start..s.end].to_owned(), Some(s.anchor.clone()))
            }
            None => (body.to_owned(), None),
        };
        Ok(DocView {
            doc: summary(&project.id, doc),
            rev,
            title: title.to_owned(),
            text,
            section,
            outline: sections,
            revisions: doc
                .revisions
                .iter()
                .map(|r| RevisionInfo {
                    n: r.n,
                    id: r.id.clone(),
                    author: r.author.clone(),
                    cause: r.cause,
                    summary: r.summary.clone(),
                    hash: r.hash.clone(),
                    at_ms: r.at_ms,
                    unreviewed: doc.carries(r.n),
                })
                .collect(),
            proposals: doc
                .proposals
                .values()
                .map(|q| ProposalInfo {
                    id: q.id.clone(),
                    author: q.author.clone(),
                    state: q.state,
                    base: q.base,
                    decided_by: q.decided_by.clone(),
                    reason: q.reason.clone(),
                    result: q.result,
                })
                .collect(),
            attachments: doc.attachments.values().cloned().collect(),
        })
    })?;
    shelf::mark(ctx, project, std::slice::from_mut(&mut view.doc))?;
    Ok(view)
}

/// A task's parents, nearest first: `parent`, else `milestone`, at most 8.
pub fn ancestors(board: &home::Board, task: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut at = task.to_owned();
    while out.len() < 8 {
        let Some(t) = board.live(&at) else { break };
        let next = ["parent", "milestone"].iter().find_map(|f| {
            t.value(f)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        });
        match next {
            Some(n) if n != task && !out.iter().any(|o| o == n) => {
                out.push(n.to_owned());
                n.clone_into(&mut at);
            }
            _ => break,
        }
    }
    out
}

/// The `## Docs` section for a task's prompt.
pub fn prompt(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    task: &str,
    tools: bool,
) -> Result<Option<String>, RpcError> {
    let mine = if crate::methods::caller::is_session(ctx) {
        docs::Library::default()
    } else {
        ctx.kernel.read(|conn| shelf::personal(conn, &project.id))?
    };
    let folder = match shelf::folder_of(ctx, project)? {
        Some(_) => Some(shelf::read(board, ctx, project, Scope::Team, |lib| {
            Ok(lib.clone())
        })?),
        None => None,
    };
    board.read_replica(project, |log| {
        let state = log.state();
        if state.live(task).is_none() {
            return Err(RpcError::not_found(format!("no task `{task}`")));
        }
        let up = ancestors(state, task);
        let team = folder.as_ref().unwrap_or(&state.docs);
        let picks = docs::prompt::pick(&[team, &mine], task, &up);
        let options = docs::prompt::Options {
            tools,
            ..docs::prompt::Options::default()
        };
        Ok(docs::prompt::section(&picks, options))
    })
}

/// Store an image beside the line and record it on the doc.
pub fn attach(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    p: super::types::AttachParams,
) -> Result<DocSaved, RpcError> {
    let meta = std::fs::metadata(&p.file)
        .map_err(|e| RpcError::invalid_params(format!("read {}: {e}", p.file)))?;
    if meta.len() == 0 || meta.len() > model::IMAGE_BYTES {
        return Err(RpcError::invalid_params(format!(
            "an image is 1 to {} bytes",
            model::IMAGE_BYTES
        )));
    }
    let bytes = std::fs::read(&p.file)
        .map_err(|e| RpcError::invalid_params(format!("read {}: {e}", p.file)))?;
    let (mime, ext) = model::sniff_image(&bytes).ok_or_else(|| {
        RpcError::invalid_params("only PNG, JPEG, GIF and WebP images can be attached")
    })?;
    let name = format!(
        "{}.{ext}",
        model::hex(&<sha2::Sha256 as sha2::Digest>::digest(&bytes))
    );
    let dir = board.homes.attachments(&project.id);
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join(&name), &bytes))
        .map_err(|e| RpcError::internal(format!("store {name}: {e}")))?;
    let op = Op::Attach {
        doc: p.doc.clone(),
        name,
        mime: mime.to_owned(),
        bytes: meta.len(),
    };
    write_ref(board, ctx, project, &p.doc, (p.cid, p.author), op)
}

/// Make a task that writes an accepted (or reviewed) team doc into the
/// repository, and link the doc to it.
pub fn publish(
    board: &Board,
    ctx: &Ctx<'_>,
    project: &Project,
    p: &super::types::PublishParams,
) -> Result<crate::methods::task::types::TaskView, RpcError> {
    model::check_publish_path(&p.path).map_err(RpcError::invalid_params)?;
    let (id, slug, n) = shelf::read(board, ctx, project, Scope::Team, |lib: &Library| {
        let doc = lib.resolve(&p.doc).ok_or_else(|| {
            RpcError::not_found(format!("no team doc `{}`", p.doc))
                .hint("Personal docs are not published; promote one to the team first.")
        })?;
        if doc.status != Status::Accepted && doc.unreviewed() {
            return Err(RpcError::conflict(format!(
                "{} holds unreviewed agent text; review it first",
                doc.handle()
            )));
        }
        Ok((doc.id.clone(), doc.slug.clone(), doc.head().n))
    })?;
    let model = crate::homes::status_model(std::path::Path::new(&project.path))?;
    let mut fields = home::model::defaults(&model);
    fields.insert(
        "title".into(),
        format!("Publish doc {slug} (rev {n}) to {}", p.path).into(),
    );
    fields.insert(
        "body".into(),
        format!(
            "Write rev {n} of the doc `{slug}` to `{}`, as it is.",
            p.path
        )
        .into(),
    );
    fields.insert("writes".into(), vec![p.path.clone()].into());
    fields.insert("risk".into(), "elevated".into());
    let task = format!("t-{}", crate::methods::task::board::random_hex());
    let cid = cid_or_new(p.cid.clone());
    let command = home::Command::Create {
        id: task.clone(),
        fields,
    };
    let (renamed, _) =
        crate::methods::task::board::applied(board.submit(ctx, project, &cid, &command)?)?;
    let task = renamed.unwrap_or(task);
    let link = Op::Link {
        doc: id,
        target: format!("task:{task}"),
        rel: Rel::Context,
        remove: false,
        replace: false,
    };
    write(
        board,
        ctx,
        project,
        Scope::Team,
        (&format!("{cid}/link"), &principal(ctx)),
        link,
    )?;
    board.task(ctx, project, &task)
}
