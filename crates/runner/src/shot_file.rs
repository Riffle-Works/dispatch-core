//! Which files in a `SHOTS_DIR` are screenshots. The agent writes the
//! browser steps, so whatever they leave there is untrusted: a link to a
//! secret, or a secret renamed `.png`, must never be kept or pushed. A
//! shot is a regular file (not a link) directly in the folder, under
//! [`MAX_BYTES`], whose first bytes say PNG, JPEG or WebP. Its bytes are
//! read once and checked; what is pushed is those bytes, never the path
//! read again.

use std::fmt::Write as _;
use std::io::Read;
use std::path::Path;
use terminals::platform::Canonical as _;

use kernel::rpc::RpcError;

use crate::git::git;

use crate::model::Shot;

/// The largest screenshot kept.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// At most this many screenshots of one side are kept.
pub const MAX_SHOTS: usize = 12;

/// The image kind its first bytes say, if one a screenshot may be.
pub fn kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpeg")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// A file name that may be a screenshot: plain (safe in a git tree and a
/// URL, no path) with an image extension.
pub fn wanted_name(n: &str) -> bool {
    let lower = n.to_ascii_lowercase();
    !n.starts_with('.')
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && [".png", ".jpg", ".jpeg", ".webp"]
            .iter()
            .any(|e| lower.ends_with(e))
}

/// The bytes of screenshot `name` in `dir`, or why it is not one.
pub fn read(dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    if !wanted_name(name) {
        return Err(format!("`{name}` is not a screenshot's name"));
    }
    let path = dir.join(name);
    let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("`{name}`: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("`{name}` is not a regular file"));
    }
    if meta.len() > MAX_BYTES {
        return Err(format!("`{name}` is over {MAX_BYTES} bytes"));
    }
    let root = dir
        .canonical()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let real = path.canonical().map_err(|e| format!("`{name}`: {e}"))?;
    if real.parent() != Some(root.as_path()) {
        return Err(format!("`{name}` is outside the screenshots folder"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&real)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("`{name}`: {e}"))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("`{name}` is over {MAX_BYTES} bytes"));
    }
    // Checked again after the read: a file swapped for a link meanwhile is
    // refused even if what it led to looked like an image.
    let after = std::fs::symlink_metadata(&path).map_err(|e| format!("`{name}`: {e}"))?;
    if !after.file_type().is_file() {
        return Err(format!("`{name}` is not a regular file"));
    }
    if kind(&bytes).is_none() {
        return Err(format!("`{name}` is not a PNG, JPEG or WebP image"));
    }
    Ok(bytes)
}

/// What was found in a screenshots folder.
#[derive(Debug, Default)]
pub struct Found {
    pub shots: Vec<Shot>,
    /// Why each file that was not kept was refused.
    pub refused: Vec<String>,
}

/// The screenshots in `dir`, by name, as shots taken `when`.
pub fn collect(dir: &Path, when: &str) -> Found {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| wanted_name(n))
        .collect();
    names.sort();
    let mut found = Found::default();
    for name in names {
        if found.shots.len() == MAX_SHOTS {
            found
                .refused
                .push(format!("`{name}`: more than {MAX_SHOTS} screenshots"));
            continue;
        }
        match read(dir, &name) {
            Ok(_) => found.shots.push(Shot {
                path: dir.join(&name).to_string_lossy().into_owned(),
                name,
                when: when.to_owned(),
                url: None,
            }),
            Err(why) => found.refused.push(why),
        }
    }
    found
}

/// Push `shots` to `remote` as one commit on branch `branch`, built
/// without touching any worktree, and give each its URL on GitHub's
/// `repo` (`owner/name`). Each shot is read and checked again here, and
/// its checked bytes are what is pushed: a file swapped for a link since
/// it was collected is refused, and nothing is pushed. The commit's sha.
/// (No new way out: the agent can already commit any file it reads to its branch, which is pushed.)
pub fn publish(
    repo_dir: &Path,
    remote: &str,
    branch: &str,
    repo: &str,
    shots: &mut [Shot],
) -> Result<String, RpcError> {
    let mut tree = String::new();
    for s in shots.iter() {
        let path = Path::new(&s.path);
        let bytes = path
            .parent()
            .ok_or_else(|| format!("`{}` has no folder", s.name))
            .and_then(|dir| read(dir, &s.name))
            .map_err(|why| RpcError::invalid_params(format!("not pushed: {why}")))?;
        let blob = crate::git::git_stdin(repo_dir, &["hash-object", "-w", "--stdin"], &bytes)?;
        let _ = writeln!(tree, "100644 blob {blob}\t{}-{}", s.when, s.name);
    }
    let tree = crate::git::git_stdin(repo_dir, &["mktree"], tree.as_bytes())?;
    let mut args = crate::merge::IDENTITY.to_vec();
    args.extend([
        "commit-tree",
        tree.as_str(),
        "-m",
        "Screenshots from Dispatch",
    ]);
    let sha = git(repo_dir, &args)?;
    let target = format!("{sha}:refs/heads/{branch}");
    git(repo_dir, &["push", "-q", "--force", remote, &target])?;
    for s in shots.iter_mut() {
        s.url = Some(format!(
            "https://github.com/{repo}/blob/{sha}/{}-{}?raw=true",
            s.when, s.name
        ));
    }
    Ok(sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n rest";

    fn names(f: &Found) -> Vec<&str> {
        f.shots.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn only_real_images_with_plain_names_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("b.png"), PNG).unwrap();
        std::fs::write(d.join("a.JPG"), [0xff, 0xd8, 0xff, 0xe0]).unwrap();
        std::fs::write(d.join("c.webp"), b"RIFF\0\0\0\0WEBPVP8 ").unwrap();
        std::fs::write(d.join("key.png"), "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        std::fs::write(d.join("notes.txt"), PNG).unwrap();
        std::fs::write(d.join("bad name.png"), PNG).unwrap();
        std::fs::write(d.join(".hidden.png"), PNG).unwrap();
        let f = collect(d, "after");
        assert_eq!(names(&f), ["a.JPG", "b.png", "c.webp"]);
        assert_eq!(f.refused.len(), 1, "{:?}", f.refused);
        assert!(f.refused[0].contains("not a PNG"), "{:?}", f.refused);
        assert_eq!(collect(&d.join("none"), "after").shots, Vec::new());
    }

    #[test]
    fn a_link_to_a_secret_is_refused_even_when_the_secret_is_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let shots = dir.path().join("shots");
        std::fs::create_dir(&shots).unwrap();
        let secret = dir.path().join("id_ed25519");
        std::fs::write(&secret, "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        let image = dir.path().join("private.png");
        std::fs::write(&image, PNG).unwrap();
        terminals::platform::symlink(&secret, shots.join("a.png")).unwrap();
        terminals::platform::symlink(&image, shots.join("b.png")).unwrap();
        terminals::platform::symlink(&shots, shots.join("c.png")).unwrap();
        let f = collect(&shots, "after");
        assert_eq!(names(&f), Vec::<&str>::new());
        assert_eq!(f.refused.len(), 3, "{:?}", f.refused);
        assert!(
            f.refused.iter().all(|r| r.contains("not a regular file")),
            "{:?}",
            f.refused
        );
        assert!(read(&shots, "a.png").is_err());
    }

    #[test]
    fn a_shot_too_big_or_named_with_a_path_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut big = PNG.to_vec();
        big.resize(usize::try_from(MAX_BYTES).unwrap() + 1, 0);
        std::fs::write(dir.path().join("big.png"), big).unwrap();
        let err = read(dir.path(), "big.png").unwrap_err();
        assert!(err.contains("over"), "{err}");
        assert!(read(dir.path(), "../x.png").is_err());
        let mut many = Vec::new();
        for i in 0..=MAX_SHOTS {
            let n = format!("s{i:02}.png");
            std::fs::write(dir.path().join(&n), PNG).unwrap();
            many.push(n);
        }
        let f = collect(dir.path(), "after");
        assert_eq!(f.shots.len(), MAX_SHOTS);
    }

    #[test]
    fn screenshots_are_pushed_as_one_commit_and_linked_by_its_sha() {
        let dir = tempfile::tempdir().unwrap();
        let (work, remote) = (dir.path().join("w"), dir.path().join("r.git"));
        git(
            dir.path(),
            &["init", "-q", "--bare", &remote.to_string_lossy()],
        )
        .unwrap();
        git(dir.path(), &["init", "-q", &work.to_string_lossy()]).unwrap();
        let png = dir.path().join("a.png");
        std::fs::write(&png, PNG).unwrap();
        let mut shots = vec![Shot {
            name: "a.png".into(),
            when: "after".into(),
            path: png.to_string_lossy().into_owned(),
            url: None,
        }];
        let sha = publish(
            &work,
            &remote.to_string_lossy(),
            "dispatch-shots/r-1",
            "o/n",
            &mut shots,
        )
        .unwrap();
        assert_eq!(
            shots[0].url.as_deref(),
            Some(format!("https://github.com/o/n/blob/{sha}/after-a.png?raw=true").as_str())
        );
        let listed = git(&remote, &["ls-tree", "--name-only", "dispatch-shots/r-1"]).unwrap();
        assert_eq!(listed, "after-a.png");
        let pushed = git(&remote, &["show", "dispatch-shots/r-1:after-a.png"]).unwrap();
        // `git` hands output back as lossy text; the image bytes went in.
        assert!(
            pushed.contains("PNG\r\n") && pushed.ends_with(" rest"),
            "{pushed:?}"
        );

        // Swapped for a link to a secret after it was collected: refused,
        // and the branch keeps what it had.
        let secret = dir.path().join("id_ed25519");
        std::fs::write(&secret, "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        std::fs::remove_file(&png).unwrap();
        terminals::platform::symlink(&secret, &png).unwrap();
        shots[0].url = None;
        let err = publish(
            &work,
            &remote.to_string_lossy(),
            "dispatch-shots/r-1",
            "o/n",
            &mut shots,
        )
        .unwrap_err();
        assert!(
            err.message.contains("not a regular file"),
            "{}",
            err.message
        );
        assert_eq!(shots[0].url, None);
        assert_eq!(
            git(&remote, &["rev-parse", "dispatch-shots/r-1"]).unwrap(),
            sha
        );
    }
}
