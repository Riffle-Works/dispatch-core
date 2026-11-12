//! GitHub's REST API for one repository: its issues as a [`Tracker`], and
//! its pull requests (list, diff, comment, review).
//!
//! An issue's status is `open` or `closed`; its assignee is the first
//! assignee's login. Pull requests come back from the issues endpoint too
//! and are left out of the sync.

use serde_json::{Value, json};

use crate::http::{Http, Request, Response};
use crate::merge::Values;
use crate::pr::{PullRequest, Review};
use crate::tracker::{Comment, ErrorKind, Issue, Provider, Result, Tracker, TrackerError};

const API: &str = "https://api.github.com";
const MAX_PAGES: usize = 50;

#[derive(Debug)]
pub struct Github<H: Http> {
    http: H,
    token: String,
    /// `owner/name`.
    repo: String,
}

fn api(message: impl Into<String>) -> TrackerError {
    TrackerError::new(ErrorKind::Api, message)
}

fn issue(node: &Value) -> Issue {
    let mut labels: Vec<String> = node["labels"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l["name"].as_str())
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    labels.sort();
    let mut values = Values::new();
    values.insert("title".into(), node["title"].clone());
    let body = node["body"].as_str().unwrap_or("").replace("\r\n", "\n");
    values.insert("body".into(), Value::from(body.trim_end()));
    values.insert("status".into(), node["state"].clone());
    values.insert("labels".into(), Value::from(labels));
    values.insert("assignee".into(), node["assignees"][0]["login"].clone());
    let n = node["number"].as_u64().unwrap_or(0);
    Issue {
        id: n.to_string(),
        key: format!("#{n}"),
        url: node["html_url"].as_str().unwrap_or("").to_owned(),
        updated_at: node["updated_at"].as_str().unwrap_or("").to_owned(),
        values,
        archived: false,
    }
}

/// Canonical values as an issue's JSON body.
fn input(values: &Values) -> Value {
    let mut out = serde_json::Map::new();
    for (field, value) in values {
        match field.as_str() {
            "title" => {
                out.insert("title".into(), value.clone());
            }
            "body" => {
                out.insert("body".into(), value.clone());
            }
            "status" => {
                out.insert("state".into(), value.clone());
            }
            "labels" => {
                out.insert("labels".into(), value.clone());
            }
            "assignee" => {
                let list = value.as_str().map_or_else(Vec::new, |a| vec![a.to_owned()]);
                out.insert("assignees".into(), Value::from(list));
            }
            _ => {}
        }
    }
    Value::Object(out)
}

/// An issue number, refused unless it is digits, before it goes in a path.
fn number(id: &str) -> Result<u64> {
    if Provider::Github.valid_id(id) {
        id.parse()
            .map_err(|_| api(format!("`{id}` is not an issue number")))
    } else {
        Err(api(format!("`{id}` is not an issue number")))
    }
}

impl<H: Http> Github<H> {
    pub fn new(http: H, token: &str, repo: &str) -> Self {
        Github {
            http,
            token: token.to_owned(),
            repo: repo.to_owned(),
        }
    }

    fn call(
        &self,
        method: &'static str,
        path: &str,
        body: Option<Value>,
        accept: &str,
    ) -> Result<Response> {
        let answer = self.http.send(&Request {
            method,
            url: format!("{API}/repos/{}{path}", self.repo),
            headers: vec![
                ("Authorization".into(), format!("Bearer {}", self.token)),
                ("Accept".into(), accept.into()),
                ("User-Agent".into(), "dispatch-core".into()),
                ("X-GitHub-Api-Version".into(), "2022-11-28".into()),
            ],
            body: body.map(|b| b.to_string()),
        })?;
        let out_of_calls = answer.header("x-ratelimit-remaining") == Some("0");
        if answer.status == 429 || (answer.status == 403 && out_of_calls) {
            let reset = answer
                .header("x-ratelimit-reset")
                .and_then(|v| v.parse::<i64>().ok())
                .map(|s| s * 1000);
            return Err(TrackerError::new(
                ErrorKind::RateLimit {
                    retry_after_ms: reset,
                },
                "GitHub rate limit",
            ));
        }
        if answer.status == 401 {
            return Err(TrackerError::new(
                ErrorKind::Auth,
                "GitHub refused the token",
            ));
        }
        if answer.status >= 400 {
            let parsed: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
            let why = parsed["message"].as_str().unwrap_or("an error");
            return Err(api(format!(
                "GitHub answered HTTP {}: {why}",
                answer.status
            )));
        }
        Ok(answer)
    }

    fn json(&self, method: &'static str, path: &str, body: Option<Value>) -> Result<Value> {
        let answer = self.call(method, path, body, "application/vnd.github+json")?;
        serde_json::from_str(&answer.body).map_err(|e| api(format!("GitHub sent bad JSON: {e}")))
    }

    /// Every pull request in a state (`open`, `closed` or `all`), following
    /// the `Link` header page by page. Anything but a full list is an error,
    /// never a short list.
    pub fn pulls(&self, state: &str) -> Result<Vec<PullRequest>> {
        let mut out = Vec::new();
        for page in 1..=MAX_PAGES {
            let path = format!("/pulls?state={state}&per_page=100&page={page}");
            let answer = self.call("GET", &path, None, "application/vnd.github+json")?;
            let list: Value = serde_json::from_str(&answer.body)
                .map_err(|e| api(format!("GitHub sent bad JSON: {e}")))?;
            let items = list
                .as_array()
                .ok_or_else(|| api("GitHub did not answer with a list of pull requests"))?;
            if items.iter().any(|p| p["number"].as_u64().is_none()) {
                return Err(api("GitHub listed a pull request without a number"));
            }
            out.extend(items.iter().map(PullRequest::from_json));
            let more = answer
                .header("link")
                .is_some_and(|l| l.contains("rel=\"next\""));
            if !more {
                return Ok(out);
            }
        }
        Err(api(
            "GitHub listed more pull requests than one pass pages through",
        ))
    }

    /// One pull request, by number.
    pub fn pull(&self, number: u64) -> Result<PullRequest> {
        let v = self.json("GET", &format!("/pulls/{number}"), None)?;
        if v["number"].as_u64() != Some(number) || v["state"].as_str().is_none() {
            return Err(api(format!(
                "GitHub sent an odd answer for pull request #{number}"
            )));
        }
        Ok(PullRequest::from_json(&v))
    }

    /// A pull request's diff.
    pub fn diff(&self, number: u64) -> Result<String> {
        Ok(self
            .call(
                "GET",
                &format!("/pulls/{number}"),
                None,
                "application/vnd.github.diff",
            )?
            .body)
    }

    /// Comment on a pull request's conversation.
    pub fn comment_on_pull(&self, number: u64, body: &str) -> Result<Comment> {
        self.add_comment(&number.to_string(), body)
    }

    /// Review a pull request: approve, request changes, or comment.
    pub fn review(&self, number: u64, review: Review, body: &str) -> Result<()> {
        self.json(
            "POST",
            &format!("/pulls/{number}/reviews"),
            Some(json!({ "event": review.event(), "body": body })),
        )?;
        Ok(())
    }
}

impl<H: Http> Tracker for Github<H> {
    fn provider(&self) -> Provider {
        Provider::Github
    }

    fn changed_since(&self, since: Option<&str>) -> Result<Vec<Issue>> {
        let mut out = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut path =
                format!("/issues?state=all&sort=updated&direction=asc&per_page=100&page={page}");
            if let Some(since) = since {
                path = format!("{path}&since={since}");
            }
            let list = self.json("GET", &path, None)?;
            let items = list.as_array().cloned().unwrap_or_default();
            out.extend(
                items
                    .iter()
                    .filter(|i| i.get("pull_request").is_none())
                    .map(issue),
            );
            if items.len() < 100 {
                return Ok(out);
            }
        }
        Err(api(
            "GitHub returned more issues than one pass pages through; try again",
        ))
    }

    fn get(&self, ids: &[String]) -> Result<Vec<Issue>> {
        ids.iter()
            .map(|id| {
                let n = number(id)?;
                self.json("GET", &format!("/issues/{n}"), None)
                    .map(|v| issue(&v))
            })
            .collect()
    }

    fn create(&self, values: &Values) -> Result<Issue> {
        let mut body = input(values);
        let closed = body.get("state").and_then(Value::as_str) == Some("closed");
        if let Some(map) = body.as_object_mut() {
            map.remove("state");
        }
        let made = issue(&self.json("POST", "/issues", Some(body))?);
        if closed {
            return self.update(&made.id, &[("status".to_owned(), json!("closed"))].into());
        }
        Ok(made)
    }

    fn update(&self, id: &str, values: &Values) -> Result<Issue> {
        let n = number(id)?;
        Ok(issue(&self.json(
            "PATCH",
            &format!("/issues/{n}"),
            Some(input(values)),
        )?))
    }

    fn comments(&self, id: &str) -> Result<Vec<Comment>> {
        let n = number(id)?;
        let list = self.json("GET", &format!("/issues/{n}/comments?per_page=100"), None)?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| Comment {
                id: c["id"].as_u64().map_or_else(String::new, |n| n.to_string()),
                body: c["body"].as_str().unwrap_or("").to_owned(),
                author: c["user"]["login"].as_str().unwrap_or("someone").to_owned(),
            })
            .collect())
    }

    fn add_comment(&self, id: &str, body: &str) -> Result<Comment> {
        let n = number(id)?;
        let c = self.json(
            "POST",
            &format!("/issues/{n}/comments"),
            Some(json!({ "body": body })),
        )?;
        Ok(Comment {
            id: c["id"].as_u64().map_or_else(String::new, |n| n.to_string()),
            body: body.to_owned(),
            author: c["user"]["login"].as_str().unwrap_or("dispatch").to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Canned;

    #[test]
    fn issues_skip_pull_requests_and_read_state_labels_and_assignee() {
        let page = r#"[
          {"number":3,"title":"Bug","body":"Steps\r\n","state":"closed","updated_at":"2026-07-05T00:00:00Z","html_url":"u","labels":[{"name":"Bug"}],"assignees":[{"login":"octocat"}]},
          {"number":4,"title":"PR","state":"open","updated_at":"2026-07-05T00:00:00Z","pull_request":{}}
        ]"#;
        let client = Github::new(Canned::new([(200, page)]), "ghp_test", "acme/app");
        let issues = client.changed_since(Some("2026-07-01T00:00:00Z")).unwrap();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].id, "3");
        assert_eq!(issues[0].values["status"], "closed");
        assert_eq!(issues[0].values["body"], "Steps");
        assert_eq!(issues[0].values["labels"], json!(["bug"]));
        assert_eq!(issues[0].values["assignee"], "octocat");
        let sent = &client.http.sent.borrow()[0];
        assert!(
            sent.url
                .starts_with("https://api.github.com/repos/acme/app/issues?state=all")
        );
        assert!(sent.url.ends_with("&since=2026-07-01T00:00:00Z"));
        assert_eq!(sent.headers[0].1, "Bearer ghp_test");
    }

    #[test]
    fn an_update_sends_state_and_assignees() {
        let answer = r#"{"number":3,"title":"Bug","state":"open","updated_at":"2026-07-06T00:00:00Z","labels":[],"assignees":[]}"#;
        let client = Github::new(Canned::new([(200, answer)]), "t", "acme/app");
        let values: Values = [
            ("status".to_owned(), json!("open")),
            ("assignee".to_owned(), json!("octocat")),
        ]
        .into();
        client.update("3", &values).unwrap();
        let sent = client.http.sent.borrow()[0].clone();
        assert_eq!(sent.method, "PATCH");
        let body: Value = serde_json::from_str(sent.body.as_deref().unwrap()).unwrap();
        assert_eq!(body, json!({"state": "open", "assignees": ["octocat"]}));
    }

    #[test]
    fn an_issue_id_that_is_not_a_number_never_reaches_a_request() {
        let client = Github::new(Canned::new([(200, "{}")]), "t", "a/b");
        for bad in ["1/../../user", "1?x=y", "", "-1", "１"] {
            assert!(client.get(&[bad.into()]).is_err(), "{bad}");
            assert!(client.comments(bad).is_err(), "{bad}");
            assert!(client.update(bad, &Values::new()).is_err(), "{bad}");
        }
        assert!(client.http.sent.borrow().is_empty());
    }

    #[test]
    fn pull_requests_are_paged_and_a_bad_answer_is_an_error_not_an_empty_list() {
        let http = Canned::new([
            (200, r#"[{"number":1,"state":"open"}]"#),
            (200, r#"[{"number":2,"state":"open"}]"#),
        ]);
        http.answers.borrow_mut()[0].headers =
            vec![("link".into(), "<https://x?page=2>; rel=\"next\"".into())];
        let client = Github::new(http, "t", "a/b");
        let numbers: Vec<u64> = client
            .pulls("open")
            .unwrap()
            .iter()
            .map(|p| p.number)
            .collect();
        assert_eq!(numbers, [1, 2]);
        for odd in [
            r#"{"message":"x"}"#,
            "not json",
            r#"[{"title":"no number"}]"#,
        ] {
            let client = Github::new(Canned::new([(200, odd)]), "t", "a/b");
            assert!(client.pulls("open").is_err(), "{odd}");
        }
        let client = Github::new(Canned::new([(200, r#"{"number":3}"#)]), "t", "a/b");
        assert!(client.pull(3).is_err(), "a pull request without a state");
    }

    #[test]
    fn an_exhausted_quota_is_a_rate_limit() {
        let http = Canned::new([(403, "{}")]);
        http.answers.borrow_mut()[0].headers = vec![
            ("x-ratelimit-remaining".into(), "0".into()),
            ("x-ratelimit-reset".into(), "1800000000".into()),
        ];
        let err = Github::new(http, "t", "a/b")
            .get(&["1".into()])
            .unwrap_err();
        assert_eq!(
            err.kind,
            ErrorKind::RateLimit {
                retry_after_ms: Some(1_800_000_000_000)
            }
        );
    }
}
