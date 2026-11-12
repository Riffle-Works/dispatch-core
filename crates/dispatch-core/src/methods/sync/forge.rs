//! The runner's pull requests through a project's GitHub connection: the
//! same token and repository `pr.*` and the sync use. Each call reads the
//! connection afresh, so connecting or disconnecting takes effect at once.
//!
//! `DISPATCH_GITHUB_API` points the client at another API root (a GitHub
//! Enterprise server's `https://host/api/v3`, or a test's fake).

use integrate::github::{API, Github};
use integrate::http::Network;
use integrate::pr::{Feedback, Merge, NewPull, PullRequest};
use integrate::tracker::Provider;
use kernel::Kernel;
use runner::forge::{Forge, Merged, OpenPull, PullNow, Said};

use super::store;

/// The forge the core gives its runner.
#[derive(Debug, Default)]
pub struct GithubForge;

fn client(kernel: &Kernel, project: &str) -> Result<Github<Network>, String> {
    let linked = kernel
        .read(|conn| store::one(conn, project, Provider::Github))
        .map_err(|e| e.message)?
        .ok_or_else(|| "this project is not connected to GitHub".to_owned())?;
    let repo = linked
        .settings
        .repo
        .ok_or_else(|| "its GitHub connection names no repository".to_owned())?;
    let api = std::env::var("DISPATCH_GITHUB_API").unwrap_or_else(|_| API.to_owned());
    Ok(Github::with_api(
        Network::default(),
        &linked.token,
        &repo,
        &api,
    ))
}

fn now(p: PullRequest) -> PullNow {
    PullNow {
        number: p.number,
        url: p.url,
        state: p.state,
        merged: p.merged,
        merged_as: p.merge_sha,
        head_sha: p.head_sha,
    }
}

fn said(f: Feedback) -> Said {
    Said {
        id: f.id,
        kind: f.kind,
        author: f.author,
        trusted: f.trusted,
        body: f.body,
        path: f.path,
        line: f.line,
    }
}

impl Forge for GithubForge {
    fn repo(&self, kernel: &Kernel, project: &str) -> Option<String> {
        kernel
            .read(|conn| store::one(conn, project, Provider::Github))
            .ok()
            .flatten()
            .and_then(|l| l.settings.repo)
    }

    fn open(&self, kernel: &Kernel, project: &str, pull: &OpenPull) -> Result<PullNow, String> {
        let new = NewPull {
            title: pull.title.clone(),
            head: pull.head.clone(),
            base: pull.base.clone(),
            body: pull.body.clone(),
        };
        client(kernel, project)?
            .open_pull(&new)
            .map(now)
            .map_err(|e| e.message)
    }

    fn find(&self, kernel: &Kernel, project: &str, head: &str) -> Result<Option<PullNow>, String> {
        client(kernel, project)?
            .open_pull_from(head)
            .map(|p| p.map(now))
            .map_err(|e| e.message)
    }

    fn describe(
        &self,
        kernel: &Kernel,
        project: &str,
        number: u64,
        body: &str,
    ) -> Result<(), String> {
        client(kernel, project)?
            .describe_pull(number, body)
            .map_err(|e| e.message)
    }

    fn get(&self, kernel: &Kernel, project: &str, number: u64) -> Result<PullNow, String> {
        client(kernel, project)?
            .pull(number)
            .map(now)
            .map_err(|e| e.message)
    }

    fn feedback(&self, kernel: &Kernel, project: &str, number: u64) -> Result<Vec<Said>, String> {
        client(kernel, project)?
            .feedback(number)
            .map(|list| list.into_iter().map(said).collect())
            .map_err(|e| e.message)
    }

    fn ci(&self, kernel: &Kernel, project: &str, sha: &str) -> Result<Option<String>, String> {
        client(kernel, project)?.ci(sha).map_err(|e| e.message)
    }

    fn merge(
        &self,
        kernel: &Kernel,
        project: &str,
        number: u64,
        head: &str,
    ) -> Result<Merged, String> {
        let gh = client(kernel, project)?;
        let method = gh
            .merge_method()
            .map_err(|e| e.message)?
            .ok_or_else(|| "the repository allows no way to merge a pull request".to_owned())?;
        match gh.merge_pull(number, method, head).map_err(|e| e.message)? {
            Merge::Merged { sha } => Ok(Merged::Done(sha)),
            Merge::HeadMoved { head } => Ok(Merged::HeadMoved(head)),
        }
    }
}
