//! Which project here is the one a run came from.

use super::{Place, Source};

/// A project here, as far as finding it goes.
#[derive(Debug, Clone, Default)]
pub struct Here {
    pub id: String,
    /// Its id at its home, when that is another machine.
    pub home: Option<String>,
    pub origin: Option<String>,
    pub subdir: Option<String>,
}

/// A repo's address without what differs between two clones of it: how it is
/// reached, who signs in, the case of the host, a `.git` at the end.
pub fn repo_key(origin: &str) -> String {
    let rest = origin.split_once("://").map_or(origin, |(_, r)| r);
    let scp = !origin.contains("://") && !origin.contains('\\');
    let (host, path) = match (scp, rest.split_once('/'), rest.split_once(':')) {
        // `git@host:owner/repo`, but not `C:/folder`.
        (true, _, Some((h, p))) if h.len() > 1 && !h.contains('/') => (h, p),
        (_, Some((h, p)), _) => (h, p),
        _ => (rest, ""),
    };
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let path = if host == "github.com" {
        path.to_ascii_lowercase()
    } else {
        path.to_owned()
    };
    format!("{host}/{path}")
}

/// The project here that is the run's: the same one by id, one it has been
/// in, else the one on the same repo and folder.
pub fn same<'a>(all: &'a [Here], source: &Source, been: &[Place]) -> Option<&'a Here> {
    let known = |id: &String| source.ids.contains(id) || been.iter().any(|b| b.project == *id);
    all.iter()
        .find(|h| known(&h.id) || h.home.as_ref().is_some_and(known))
        .or_else(|| {
            let want = repo_key(source.origin.as_deref()?);
            all.iter().find(|h| {
                h.subdir == source.subdir && h.origin.as_deref().map(repo_key) == Some(want.clone())
            })
        })
}
