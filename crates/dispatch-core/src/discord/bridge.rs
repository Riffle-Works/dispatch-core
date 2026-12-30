//! What the built-in Discord gateway decides, as values: how a piece of
//! mail reads as a Discord post, and what a person's reply in Discord
//! becomes on the core. Nothing here talks to the core or to Discord.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The gateway's name: people are `ext:discord/<name>`.
pub const GATEWAY: &str = "discord";

/// Discord's limit for one message's text.
pub const MAX_POST: usize = 2000;

/// The most text one piece of mail becomes, across its posts.
const MAX_BODY: usize = 5600;
const CUT: &str = "… (cut: too long for Discord)";

/// Someone the gateway speaks for: their name here and their Discord id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// A message as the core's inbox gives it: only what the gateway reads.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mail {
    pub id: String,
    pub from: String,
    pub to: Vec<String>,
    pub body: String,
    pub kind: String,
    #[serde(default)]
    pub blocking: Option<bool>,
    #[serde(default)]
    pub choices: Option<Vec<String>>,
}

/// What one post carried, kept until its answers stop coming.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tracked {
    /// The Dispatch message.
    pub message: String,
    /// Who sent it: where words after its answer go.
    pub from: String,
    pub choices: Vec<String>,
    /// The Discord ids of those it was written to: only they answer it.
    #[serde(default)]
    pub for_ids: Vec<String>,
}

/// What a person's words in Discord become on the core.
#[derive(Debug, Clone, PartialEq)]
pub enum Carry {
    /// The answer to the mail, from someone it was written to.
    Answer(Value),
    /// A message in its thread, from someone else the gateway speaks for:
    /// their words reach the sender, but they cannot answer for another.
    Aside(Value),
}

/// One post to make: its texts in order, and whom to mention.
#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    pub chunks: Vec<String>,
    pub mention: Vec<String>,
}

/// A reply in Discord, as the gateway sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub author: String,
    pub text: String,
}

pub fn address(name: &str) -> String {
    format!("ext:{GATEWAY}/{name}")
}

/// The text of the post: who wrote, their words, and the answers offered.
pub fn post_text(mail: &Mail) -> String {
    let asks = matches!(mail.kind.as_str(), "question" | "handoff");
    let verb = match (asks, mail.blocking == Some(true)) {
        (false, _) => "says",
        (true, true) => "asks, and is waiting for the answer",
        (true, false) => "asks",
    };
    // Nobody can open a link into Dispatch from Discord.
    let body = home::linked::plain(&mail.body);
    let body = if body.chars().count() > MAX_BODY {
        let kept: String = body.chars().take(MAX_BODY - CUT.chars().count()).collect();
        format!("{kept}{CUT}")
    } else {
        body
    };
    let offered = match mail.choices.as_deref() {
        Some(c) if !c.is_empty() => {
            let listed: Vec<String> = c.iter().map(|c| format!("`{c}`")).collect();
            format!("\nAnswer with one of: {}", listed.join(" | "))
        }
        _ => String::new(),
    };
    format!("**{}** {verb}:\n{body}{offered}", mail.from)
}

/// `text` in pieces Discord accepts, broken at a line or a space when one
/// is near the limit.
pub fn split(text: &str, most: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: &str = text;
    while rest.chars().count() > most {
        let end = rest.char_indices().nth(most).map_or(rest.len(), |(i, _)| i);
        let head = &rest[..end];
        let cut = head
            .rfind('\n')
            .or_else(|| head.rfind(' '))
            .filter(|i| *i > end / 2)
            .unwrap_or(end);
        out.push(rest[..cut].trim_end().to_owned());
        rest = rest[cut..].trim_start();
    }
    out.push(rest.to_owned());
    out
}

/// The post for a piece of mail, mentioning everyone it is for that the
/// gateway speaks for, with a grey line saying how to answer. None when it
/// is for none of them.
pub fn outgoing(mail: &Mail, people: &[Person]) -> Option<Post> {
    let mention: Vec<String> = mail
        .to
        .iter()
        .filter_map(|a| people.iter().find(|p| address(&p.name) == *a))
        .map(|p| p.id.clone())
        .collect();
    if mention.is_empty() {
        return None;
    }
    let tags: Vec<String> = mention.iter().map(|id| format!("<@{id}>")).collect();
    let footer = "-# Sent through Dispatch. Reply to this message to answer.";
    let text = format!("{} {}", tags.join(" "), post_text(mail));
    let mut chunks = split(&text, MAX_POST - footer.len() - 1);
    if let Some(last) = chunks.last_mut() {
        last.push('\n');
        last.push_str(footer);
    }
    Some(Post { chunks, mention })
}

/// The choice a person's words name, whatever the case or the marks around
/// it.
pub fn pick(text: &str, choices: &[String]) -> Option<String> {
    let bare = |s: &str| {
        s.trim()
            .trim_start_matches(['`', '"', '\'', '*', '_'])
            .trim_end_matches(['`', '"', '\'', '*', '_', '.', '!'])
            .to_lowercase()
    };
    choices.iter().find(|c| bare(c) == bare(text)).cloned()
}

/// What a person's reply becomes: the answer to the mail its post carried
/// when it was written to them, else a message in its thread. None from
/// someone the gateway does not speak for, or with no words.
pub fn reply(said: &Said, tracked: &Tracked, people: &[Person]) -> Option<Carry> {
    let person = people.iter().find(|p| p.id == said.author)?;
    let body = said.text.trim();
    if body.is_empty() {
        return None;
    }
    let mut out = json!({
        "message": tracked.message,
        "body": body,
        "as": address(&person.name),
    });
    if !tracked.for_ids.contains(&person.id) {
        return Some(Carry::Aside(follow_up(&out, tracked)));
    }
    if let Some(choice) = pick(body, &tracked.choices) {
        out["choice"] = Value::from(choice);
    }
    Some(Carry::Answer(out))
}

/// Words after a question's answer (the core takes one answer): a plain
/// message in the same thread, to whoever sent it.
pub fn follow_up(reply: &Value, tracked: &Tracked) -> Value {
    json!({
        "to": [tracked.from],
        "body": reply["body"],
        "replyTo": tracked.message,
        "as": reply["as"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people() -> Vec<Person> {
        vec![
            Person {
                name: "hadi".into(),
                id: "111".into(),
                label: None,
            },
            Person {
                name: "wyat".into(),
                id: "222".into(),
                label: None,
            },
        ]
    }

    fn mail() -> Mail {
        Mail {
            id: "m-1".into(),
            from: "agent:me/s1".into(),
            to: vec!["ext:discord/hadi".into()],
            body: "Which address?".into(),
            kind: "question".into(),
            blocking: Some(true),
            choices: Some(vec!["home".into(), "office".into()]),
        }
    }

    #[test]
    fn mail_becomes_one_post_mentioning_whom_it_is_for() {
        let post = outgoing(&mail(), &people()).unwrap();
        assert_eq!(post.mention, ["111"]);
        assert_eq!(post.chunks.len(), 1);
        let text = &post.chunks[0];
        assert!(
            text.starts_with(
                "<@111> **agent:me/s1** asks, and is waiting for the answer:\nWhich address?\n\
                 Answer with one of: `home` | `office`\n-# Sent through Dispatch."
            ),
            "{text}"
        );
        let mut both = mail();
        both.to = vec![
            "ext:discord/wyat".into(),
            "agent:me/s2".into(),
            "ext:discord/hadi".into(),
        ];
        assert_eq!(outgoing(&both, &people()).unwrap().mention, ["222", "111"]);
        let mut nobody = mail();
        nobody.to = vec!["ext:discord/zed".into()];
        assert!(outgoing(&nobody, &people()).is_none());
    }

    #[test]
    fn a_link_reads_as_its_words() {
        let mut linked = mail();
        linked.body = "See [APP-3 · Fix login](dispatch:task/p-1/t-1).".into();
        let post = outgoing(&linked, &people()).unwrap();
        assert!(post.chunks.concat().contains("See APP-3 · Fix login."));
    }

    #[test]
    fn a_long_body_is_cut_and_split_under_discords_limit() {
        let mut long = mail();
        long.body = "word ".repeat(3000);
        let post = outgoing(&long, &people()).unwrap();
        assert!(post.chunks.len() >= 3, "{}", post.chunks.len());
        assert!(post.chunks.iter().all(|c| c.chars().count() <= MAX_POST));
        assert!(post.chunks.last().unwrap().contains(CUT));
        assert_eq!(split("short", 10), ["short"]);
        assert_eq!(split("aaaa bbbb cccc", 10), ["aaaa bbbb", "cccc"]);
    }

    #[test]
    fn a_reply_answers_the_mail_its_post_carried_as_the_person_who_wrote() {
        let tracked = Tracked {
            message: "m-1".into(),
            from: "agent:me/s1".into(),
            choices: vec!["home".into(), "office".into()],
            for_ids: vec!["111".into(), "222".into()],
        };
        let said = |author: &str, text: &str| Said {
            author: author.into(),
            text: text.into(),
        };
        assert_eq!(
            reply(&said("111", "Office!"), &tracked, &people()).unwrap(),
            Carry::Answer(
                json!({ "message": "m-1", "body": "Office!", "as": "ext:discord/hadi",
                    "choice": "office" })
            )
        );
        assert_eq!(
            reply(&said("222", "not sure"), &tracked, &people()).unwrap(),
            Carry::Answer(json!({ "message": "m-1", "body": "not sure",
                                  "as": "ext:discord/wyat" }))
        );
        // Someone else it speaks for, but not whom it was written to: their
        // words join the thread, and do not answer for another.
        let only_hadi = Tracked {
            for_ids: vec!["111".into()],
            ..tracked.clone()
        };
        assert_eq!(
            reply(&said("222", "Office"), &only_hadi, &people()).unwrap(),
            Carry::Aside(
                json!({ "to": ["agent:me/s1"], "body": "Office", "replyTo": "m-1",
                                 "as": "ext:discord/wyat" })
            )
        );
        assert!(reply(&said("999", "hi"), &tracked, &people()).is_none());
        assert!(reply(&said("111", "  "), &tracked, &people()).is_none());
        let Carry::Answer(answer) = reply(&said("111", "also"), &tracked, &people()).unwrap()
        else {
            panic!("an answer");
        };
        assert_eq!(
            follow_up(&answer, &tracked),
            json!({ "to": ["agent:me/s1"], "body": "also", "replyTo": "m-1",
                    "as": "ext:discord/hadi" })
        );
    }
}
