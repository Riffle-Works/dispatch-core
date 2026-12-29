//! Slack's Web API: whose token it is, the channels the bot is in, what was
//! posted in one, and posting in a thread. Behind `Http`, so tests use
//! canned answers or a fake Slack on localhost.

use integrate::http::{Http, Request, Response};
use serde_json::{Value, json};

use super::config::{Channel, Workspace};

/// The most pages of a list read.
const PAGES: usize = 10;
/// How long to wait when Slack says it is asked too often and not how long.
const WAIT_S: u64 = 30;

/// Slack's Web API, unless `DISPATCH_SLACK_API` names another (tests do).
pub fn api_base() -> String {
    std::env::var("DISPATCH_SLACK_API")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://slack.com/api".into())
        .trim_end_matches('/')
        .to_owned()
}

/// Why Slack did not do what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// No answer, or not one of Slack's: it may or may not have happened.
    Unsure(String),
    /// Asked too often: not done, ask again after this many seconds.
    Later(u64),
    /// Slack refused, by its own error word: not done.
    Refused(String),
}

impl Failed {
    /// In words for the person.
    pub fn words(&self) -> String {
        match self {
            Failed::Unsure(why) => format!("could not reach Slack: {why}"),
            Failed::Later(s) => format!("Slack asks to wait {s} seconds"),
            Failed::Refused(error) => match error.as_str() {
                "invalid_auth" | "not_authed" | "account_inactive" | "token_revoked"
                | "token_expired" => {
                    format!("Slack refused the bot token ({error})")
                }
                "missing_scope" => {
                    "the Slack app lacks a permission: add it and install the app again".into()
                }
                "not_in_channel" | "channel_not_found" => {
                    format!("the bot is not in that channel ({error})")
                }
                other => format!("Slack refused: {other}"),
            },
        }
    }
}

pub struct Rest<H> {
    pub http: H,
    pub base: String,
    pub token: String,
}

/// What Slack says of a bot token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Whose {
    pub workspace: Workspace,
    /// What the token may do, when Slack said.
    pub scopes: Option<Vec<String>>,
}

impl<H: Http> Rest<H> {
    fn send(
        &self,
        method: &'static str,
        call: &str,
        body: Option<&Value>,
    ) -> Result<(Value, Response), Failed> {
        let mut headers = vec![("Authorization".to_owned(), format!("Bearer {}", self.token))];
        if body.is_some() {
            headers.push((
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            ));
        }
        let answer = self
            .http
            .send(&Request {
                method,
                url: format!("{}/{call}", self.base),
                headers,
                body: body.map(Value::to_string),
            })
            .map_err(|e| Failed::Unsure(e.message))?;
        judge(&answer).map(|v| (v, answer))
    }

    /// Whose token this is: proves it works.
    pub fn whose(&self) -> Result<Whose, Failed> {
        let (v, answer) = self.send("POST", "auth.test", Some(&json!({})))?;
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
        Ok(Whose {
            workspace: Workspace {
                name: text("team"),
                url: text("url"),
            },
            scopes: answer
                .header("x-oauth-scopes")
                .map(|s| s.split(',').map(|s| s.trim().to_owned()).collect()),
        })
    }

    /// The channels the bot is in: only their messages reach the gateway.
    /// Slack refuses the whole call for a kind the token may not list, so it
    /// is asked only for those `whose` may.
    pub fn channels(&self, whose: &Whose) -> Result<Vec<Channel>, Failed> {
        let kinds: Vec<&str> = [
            ("channels:read", "public_channel"),
            ("groups:read", "private_channel"),
        ]
        .iter()
        .filter(|(scope, _)| {
            let may = whose.scopes.as_ref();
            may.is_none_or(|all| all.iter().any(|s| s == scope))
        })
        .map(|(_, kind)| *kind)
        .collect();
        let found = self.pages(
            &format!(
                "users.conversations?types={}&exclude_archived=true&limit=200",
                kinds.join(",")
            ),
            "channels",
        )?;
        let mut out: Vec<Channel> = found
            .iter()
            .filter_map(|c| {
                Some(Channel {
                    id: c["id"].as_str()?.to_owned(),
                    name: c["name"].as_str().unwrap_or_default().to_owned(),
                })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// What was posted in `channel` after `ts`, oldest first.
    pub fn since(&self, channel: &str, ts: &str) -> Result<Vec<Value>, Failed> {
        let mut out = self.pages(
            &format!("conversations.history?channel={channel}&oldest={ts}&limit=200"),
            "messages",
        )?;
        // Slack answers newest first.
        out.reverse();
        Ok(out)
    }

    fn pages(&self, call: &str, list: &str) -> Result<Vec<Value>, Failed> {
        let mut out = Vec::new();
        let mut cursor = String::new();
        for _ in 0..PAGES {
            let at = if cursor.is_empty() {
                call.to_owned()
            } else {
                format!("{call}&cursor={}", encode(&cursor))
            };
            let (v, _) = self.send("GET", &at, None)?;
            out.extend(v[list].as_array().into_iter().flatten().cloned());
            v["response_metadata"]["next_cursor"]
                .as_str()
                .unwrap_or_default()
                .clone_into(&mut cursor);
            if cursor.is_empty() {
                break;
            }
        }
        Ok(out)
    }

    /// Say `text`, as plain words, in the thread of the message `thread`.
    pub fn reply(&self, channel: &str, thread: &str, text: &str) -> Result<(), Failed> {
        let body = json!({
            "channel": channel,
            "thread_ts": thread,
            "text": text,
            "mrkdwn": false,
            "unfurl_links": false,
            "unfurl_media": false,
        });
        self.send("POST", "chat.postMessage", Some(&body)).map(drop)
    }
}

/// Slack's answer, or why it is none.
fn judge(answer: &Response) -> Result<Value, Failed> {
    let v: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
    if answer.status == 429 || v["error"] == "ratelimited" || v["error"] == "rate_limited" {
        let wait = answer.header("retry-after").and_then(|s| s.parse().ok());
        return Err(Failed::Later(wait.unwrap_or(WAIT_S)));
    }
    match v["ok"].as_bool() {
        Some(true) => Ok(v),
        Some(false) => Err(Failed::Refused(
            v["error"].as_str().unwrap_or("unknown").to_owned(),
        )),
        None => Err(Failed::Unsure(format!(
            "it answered {} oddly",
            answer.status
        ))),
    }
}

/// Percent-encode for a URL's query.
fn encode(text: &str) -> String {
    use std::fmt::Write as _;
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use integrate::http::Canned;

    use super::*;

    fn rest(canned: &Canned) -> Rest<&Canned> {
        Rest {
            http: canned,
            base: "https://s/api".into(),
            token: "xoxb-1".into(),
        }
    }

    #[test]
    fn a_reply_goes_in_the_thread_as_plain_words() {
        let canned = Canned::new([(200, r#"{"ok":true,"ts":"2.0"}"#)]);
        rest(&canned).reply("C1", "17.01", "A fix merged.").unwrap();
        let sent = canned.sent.borrow()[0].clone();
        assert_eq!(sent.url, "https://s/api/chat.postMessage");
        assert!(
            sent.headers
                .contains(&("Authorization".into(), "Bearer xoxb-1".into()))
        );
        let body: Value = serde_json::from_str(sent.body.as_deref().unwrap()).unwrap();
        assert_eq!(body["thread_ts"], "17.01");
        assert_eq!(body["mrkdwn"], false);
        assert_eq!(body.get("reply_broadcast"), None, "the thread only");
    }

    #[test]
    fn a_refusal_a_wait_and_no_answer_are_told_apart() {
        let canned = Canned::new([
            (200, r#"{"ok":false,"error":"is_archived"}"#),
            (429, ""),
            (502, "<html>"),
        ]);
        let r = rest(&canned);
        let say = || r.reply("C1", "1.0", "x").unwrap_err();
        assert_eq!(say(), Failed::Refused("is_archived".into()));
        assert_eq!(say(), Failed::Later(WAIT_S));
        assert!(matches!(say(), Failed::Unsure(_)));
        assert!(matches!(say(), Failed::Unsure(_)), "no answer at all");
    }

    #[test]
    fn only_the_kinds_of_channel_the_token_may_list_are_asked_for() {
        let canned = Canned::new([
            (200, r#"{"ok":true,"channels":[]}"#),
            (200, r#"{"ok":true,"channels":[]}"#),
        ]);
        let mut whose = Whose {
            workspace: Workspace {
                name: "Acme".into(),
                url: String::new(),
            },
            scopes: Some(vec!["channels:read".into()]),
        };
        rest(&canned).channels(&whose).unwrap();
        whose.scopes = None;
        rest(&canned).channels(&whose).unwrap();
        let sent = canned.sent.borrow();
        assert!(sent[0].url.contains("types=public_channel&"));
        assert!(
            sent[1]
                .url
                .contains("types=public_channel,private_channel&")
        );
    }

    #[test]
    fn what_was_posted_comes_oldest_first_across_pages() {
        let canned = Canned::new([
            (
                200,
                r#"{"ok":true,"messages":[{"ts":"4"},{"ts":"3"}],"response_metadata":{"next_cursor":"a="}}"#,
            ),
            (200, r#"{"ok":true,"messages":[{"ts":"2"}]}"#),
        ]);
        let got = rest(&canned).since("C1", "1").unwrap();
        let ts: Vec<&str> = got.iter().filter_map(|m| m["ts"].as_str()).collect();
        assert_eq!(ts, ["2", "3", "4"]);
        assert!(canned.sent.borrow()[1].url.ends_with("&cursor=a%3D"));
    }
}
