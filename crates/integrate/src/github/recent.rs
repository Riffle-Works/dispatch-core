//! What linking reads beyond the open pull requests: those closed lately,
//! the default branch and its latest commits.

use serde_json::Value;

use super::{Github, api};
use crate::http::Http;
use crate::pr::PullRequest;
use crate::tracker::Result;

/// A commit on the default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub message: String,
    pub url: String,
    pub author: String,
}

impl<H: Http> Github<H> {
    /// The `count` pull requests closed (or merged) most lately, one page.
    pub fn recently_closed(&self, count: usize) -> Result<Vec<PullRequest>> {
        let path = format!("/pulls?state=closed&sort=updated&direction=desc&per_page={count}");
        let v = self.json("GET", &path, None)?;
        let items = v
            .as_array()
            .ok_or_else(|| api("GitHub did not answer with a list of pull requests"))?;
        if items.iter().any(|p| p["number"].as_u64().is_none()) {
            return Err(api("GitHub listed a pull request without a number"));
        }
        Ok(items.iter().map(PullRequest::from_json).collect())
    }

    /// The repository's default branch.
    pub fn default_branch(&self) -> Result<String> {
        let repo = self.json("GET", "", None)?;
        repo["default_branch"]
            .as_str()
            .filter(|b| !b.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| api("GitHub named no default branch"))
    }

    /// The latest `count` commits on `branch`, newest first, one page.
    pub fn commits(&self, branch: &str, count: usize) -> Result<Vec<Commit>> {
        let path = format!("/commits?sha={}&per_page={count}", encode(branch));
        let v = self.json("GET", &path, None)?;
        let items = v
            .as_array()
            .ok_or_else(|| api("GitHub did not answer with a list of commits"))?;
        let text = |x: &Value| x.as_str().unwrap_or("").to_owned();
        Ok(items
            .iter()
            .filter(|c| c["sha"].as_str().is_some())
            .map(|c| Commit {
                sha: text(&c["sha"]),
                message: text(&c["commit"]["message"]),
                url: text(&c["html_url"]),
                author: c["author"]["login"]
                    .as_str()
                    .or(c["commit"]["author"]["name"].as_str())
                    .unwrap_or("")
                    .to_owned(),
            })
            .collect())
    }
}

/// A branch name as a query value.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::http::Canned;

    use super::*;

    #[test]
    fn commits_and_the_default_branch_are_read() {
        let gh = Github::new(
            Canned::new([
                (200, r#"{"default_branch":"trunk"}"#),
                (
                    200,
                    r#"[{"sha":"abc","html_url":"u","commit":{"message":"Fixes DIS-1","author":{"name":"W"}}},{"nosha":1}]"#,
                ),
            ]),
            "t",
            "a/b",
        );
        assert_eq!(gh.default_branch().unwrap(), "trunk");
        let commits = gh.commits("trunk", 50).unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].message, "Fixes DIS-1");
        assert_eq!(commits[0].author, "W");
        assert_eq!(encode("a b/c"), "a%20b/c");
    }
}
