//! Discord's HTTP API: who the bot is, posting, reacting, and finding a
//! channel by name. Behind `Http`, so tests use canned answers or a fake
//! Discord on localhost.

use integrate::http::{Http, Request, Response};
use serde_json::{Value, json};

/// Discord's API, unless `DISPATCH_DISCORD_API` names another (tests do).
pub fn api_base() -> String {
    std::env::var("DISPATCH_DISCORD_API")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://discord.com/api/v10".into())
        .trim_end_matches('/')
        .to_owned()
}

pub struct Rest<H> {
    pub http: H,
    pub base: String,
    pub token: String,
}

/// What went wrong, in words for the person.
pub type Failed = String;

impl<H: Http> Rest<H> {
    fn send(
        &self,
        method: &'static str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, Failed> {
        let mut headers = vec![
            ("Authorization".to_owned(), format!("Bot {}", self.token)),
            (
                "User-Agent".to_owned(),
                format!(
                    "DiscordBot (https://github.com/Riffle-Works/dispatch-core, {})",
                    env!("CARGO_PKG_VERSION")
                ),
            ),
        ];
        if body.is_some() {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        let request = Request {
            method,
            url: format!("{}{path}", self.base),
            headers,
            body: body.map(Value::to_string),
        };
        let mut answer = self.http.send(&request).map_err(|e| e.message)?;
        if answer.status == 429 {
            // Rate limited: wait as long as Discord says, once.
            std::thread::sleep(retry_after(&answer));
            answer = self.http.send(&request).map_err(|e| e.message)?;
        }
        judge(&answer)
    }

    /// The bot's own user: proves the token works.
    pub fn me(&self) -> Result<Value, Failed> {
        self.send("GET", "/users/@me", None)
    }

    /// Post `content` in `channel`, mentioning only `mention`; its id.
    pub fn post(&self, channel: &str, content: &str, mention: &[String]) -> Result<String, Failed> {
        let body = json!({
            "content": content,
            "allowed_mentions": { "parse": [], "users": mention },
        });
        let posted = self.send(
            "POST",
            &format!("/channels/{channel}/messages"),
            Some(&body),
        )?;
        posted["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Discord answered the post without an id".into())
    }

    /// Mark a message with an emoji, so its writer sees it was carried.
    pub fn react(&self, channel: &str, message: &str, emoji: &str) -> Result<(), Failed> {
        let path = format!(
            "/channels/{channel}/messages/{message}/reactions/{}/@me",
            encode(emoji)
        );
        self.send("PUT", &path, None).map(drop)
    }

    /// The id of the text channel named `name` in a server the bot is in.
    pub fn channel_named(&self, name: &str) -> Result<String, Failed> {
        let wanted = name.trim_start_matches('#').to_lowercase();
        let guilds = self.send("GET", "/users/@me/guilds", None)?;
        for guild in guilds.as_array().into_iter().flatten() {
            let id = guild["id"].as_str().unwrap_or_default();
            let channels = self.send("GET", &format!("/guilds/{id}/channels"), None)?;
            let found = channels.as_array().into_iter().flatten().find(|c| {
                c["type"] == 0 && c["name"].as_str().map(str::to_lowercase) == Some(wanted.clone())
            });
            if let Some(c) = found {
                return Ok(c["id"].as_str().unwrap_or_default().to_owned());
            }
        }
        Err(format!(
            "no text channel `{name}` in the servers the bot is in; invite it first"
        ))
    }
}

/// The answer's JSON, or why Discord refused.
fn judge(answer: &Response) -> Result<Value, Failed> {
    let body: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
    match answer.status {
        200..=299 => Ok(body),
        401 => Err("Discord refused the bot token".into()),
        403 => Err(format!(
            "Discord says the bot may not do that here: {}",
            body["message"].as_str().unwrap_or("missing access")
        )),
        404 => Err("Discord has no such channel or message".into()),
        s => Err(format!(
            "Discord answered {s}: {}",
            body["message"].as_str().unwrap_or("no reason given")
        )),
    }
}

fn retry_after(answer: &Response) -> std::time::Duration {
    let body: Value = serde_json::from_str(&answer.body).unwrap_or(Value::Null);
    let secs = body["retry_after"].as_f64().unwrap_or(1.0).clamp(0.0, 30.0);
    std::time::Duration::from_secs_f64(secs)
}

/// Percent-encode for a URL path segment.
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
            base: "https://d/api".into(),
            token: "tok".into(),
        }
    }

    #[test]
    fn a_post_mentions_only_whom_it_names_and_says_why_discord_refused() {
        let canned = Canned::new([(200, r#"{"id":"77"}"#), (401, "{}")]);
        let r = rest(&canned);
        assert_eq!(r.post("c1", "hi", &["111".into()]).unwrap(), "77");
        let sent = canned.sent.borrow()[0].clone();
        assert_eq!(sent.url, "https://d/api/channels/c1/messages");
        assert!(
            sent.headers
                .contains(&("Authorization".into(), "Bot tok".into()))
        );
        let body: Value = serde_json::from_str(sent.body.as_deref().unwrap()).unwrap();
        assert_eq!(
            body["allowed_mentions"],
            json!({ "parse": [], "users": ["111"] })
        );
        assert_eq!(r.me().unwrap_err(), "Discord refused the bot token");
        assert_eq!(encode("📨"), "%F0%9F%93%A8");
    }

    #[test]
    fn a_channel_is_found_by_name_across_the_bots_servers() {
        let canned = Canned::new([
            (200, r#"[{"id":"g1"}]"#),
            (
                200,
                r#"[{"id":"v","type":2,"name":"general"},{"id":"t","type":0,"name":"General"}]"#,
            ),
        ]);
        assert_eq!(rest(&canned).channel_named("#general").unwrap(), "t");
    }
}
