//! Issue keys (`DIS-123`) and the git branch names made from them.
//!
//! A project has a key: `key:` in its `.dispatch/config.yml`, else three
//! letters of its name. A task's key is the project's key and the `number`
//! the home stamped on it. Everything here is pure: the caller reads the
//! config and the board and passes them in.

use serde_json::Value;

use crate::rules::Board;

/// The branch format when the config names none: Linear's.
pub const DEFAULT_BRANCH_FORMAT: &str = "{person}/{key}-{title}";
/// The most characters of a title a branch name keeps.
const TITLE_CHARS: usize = 40;

/// A key Linear would accept: a letter, then up to nine letters or digits.
pub fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && key.len() <= 10
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// The key a project gets from its name: its first three letters or
/// digits, upper-cased, starting at the first letter (`dispatch-core` is
/// `DIS`). A name with no letter gets `T`.
pub fn default_key(name: &str) -> String {
    let key: String = name
        .chars()
        .skip_while(|c| !c.is_ascii_alphabetic())
        .filter(char::is_ascii_alphanumeric)
        .take(3)
        .collect::<String>()
        .to_ascii_uppercase();
    if key.is_empty() { "T".into() } else { key }
}

/// A project's key: `key` from its parsed config, else from its name.
pub fn project_key(config: &Value, name: &str) -> Result<String, String> {
    match config.get("key") {
        None | Some(Value::Null) => Ok(default_key(name)),
        Some(Value::String(key)) => {
            let key = key.trim().to_ascii_uppercase();
            if valid_key(&key) {
                Ok(key)
            } else {
                Err(format!(
                    "`key: {key}` is not a key; use a letter, then up to nine letters or digits"
                ))
            }
        }
        Some(other) => Err(format!("`key` must be text, not {other}")),
    }
}

/// The branch format a project's config names (`branchFormat`), or Linear's.
pub fn branch_format(config: &Value) -> &str {
    config
        .get("branchFormat")
        .and_then(Value::as_str)
        .filter(|f| !f.trim().is_empty())
        .unwrap_or(DEFAULT_BRANCH_FORMAT)
}

/// `KEY-n`, as shown everywhere.
pub fn format_key(key: &str, number: u64) -> String {
    format!("{key}-{number}")
}

/// A task's number, when it has one.
pub fn number_of(task: &crate::rules::Task) -> Option<u64> {
    task.value("number").and_then(Value::as_u64)
}

/// `DIS-123` (any case) split into its key and number.
pub fn parse_key(text: &str) -> Option<(String, u64)> {
    let (key, number) = text.trim().rsplit_once('-')?;
    let key = key.to_ascii_uppercase();
    if !valid_key(&key) || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((key, number.parse().ok()?))
}

/// The live task `text` names on a board whose key is `key`: a task id
/// first, then a key of this project. `None` when it names neither.
pub fn resolve(board: &Board, key: &str, text: &str) -> Option<String> {
    if board.live(text).is_some() {
        return Some(text.to_owned());
    }
    let (asked, number) = parse_key(text)?;
    if !asked.eq_ignore_ascii_case(key) {
        // A key from another project: a task that moved here keeps it.
        let old = format_key(&asked, number);
        return board
            .tasks
            .iter()
            .find(|(_, t)| {
                !t.removed
                    && t.value("movedFrom")
                        .and_then(Value::as_array)
                        .is_some_and(|keys| keys.iter().any(|k| k == old.as_str()))
            })
            .map(|(id, _)| id.clone());
    }
    board
        .tasks
        .iter()
        .find(|(_, t)| !t.removed && number_of(t) == Some(number))
        .map(|(id, _)| id.clone())
}

/// A title as a branch keeps it: lower case, words joined by `-`, cut at a
/// word to at most forty characters.
pub fn slug(title: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            word.push(c.to_ascii_lowercase());
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    let mut out = String::new();
    for w in words {
        let extra = if out.is_empty() { w.len() } else { w.len() + 1 };
        if out.len() + extra > TITLE_CHARS {
            if out.is_empty() {
                out = w.chars().take(TITLE_CHARS).collect();
            }
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.push_str(&w);
    }
    out
}

/// A person as a branch names them: `human:wyat` is `wyat`, and `none` is
/// nobody.
pub fn branch_person(who: &str) -> Option<String> {
    let name = who.rsplit_once(':').map_or(who, |(_, name)| name).trim();
    let s = slug(name);
    (!s.is_empty() && name != "none").then_some(s)
}

/// The git branch for a task: `format` with `{person}`, `{key}` (lower
/// case), `{number}` and `{title}` filled in. With no person, a `{person}/`
/// segment is dropped.
pub fn branch_name(
    format: &str,
    key: &str,
    number: u64,
    title: &str,
    person: Option<&str>,
) -> String {
    let format = if person.is_none() {
        format.replace("{person}/", "")
    } else {
        format.to_owned()
    };
    let filled = format
        .replace("{person}", person.unwrap_or(""))
        .replace("{key}", &format_key(key, number).to_ascii_lowercase())
        .replace("{number}", &number.to_string())
        .replace("{title}", &slug(title));
    let mut out = String::new();
    for c in filled.chars() {
        if c == '/' && (out.is_empty() || out.ends_with('/')) {
            continue;
        }
        out.push(c);
    }
    out.trim_end_matches(['-', '/']).to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_key_comes_from_the_config_or_the_name() {
        assert_eq!(default_key("dispatch-core"), "DIS");
        assert_eq!(default_key("2fa app"), "FAA");
        assert_eq!(default_key("--"), "T");
        assert_eq!(project_key(&json!({ "key": "eng" }), "x").unwrap(), "ENG");
        assert_eq!(project_key(&Value::Null, "web").unwrap(), "WEB");
        assert!(project_key(&json!({ "key": "1X" }), "x").is_err());
        assert!(project_key(&json!({ "key": 3 }), "x").is_err());
    }

    #[test]
    fn keys_parse_in_any_case_and_ids_do_not() {
        assert_eq!(parse_key("DIS-123"), Some(("DIS".into(), 123)));
        assert_eq!(parse_key("dis-7"), Some(("DIS".into(), 7)));
        assert_eq!(parse_key("t-1a2b3c4d"), None);
        assert_eq!(parse_key("DIS-"), None);
        assert_eq!(parse_key("DIS"), None);
    }

    #[test]
    fn branch_names_follow_the_format() {
        let b = |f, p| branch_name(f, "DIS", 123, "Fix the login: tokens!", p);
        assert_eq!(
            b(DEFAULT_BRANCH_FORMAT, Some("wyat")),
            "wyat/dis-123-fix-the-login-tokens"
        );
        assert_eq!(
            b(DEFAULT_BRANCH_FORMAT, None),
            "dis-123-fix-the-login-tokens"
        );
        assert_eq!(b("feature/{number}", None), "feature/123");
        assert_eq!(branch_person("human:wyat").as_deref(), Some("wyat"));
        assert_eq!(branch_person("none"), None);
        assert_eq!(branch_format(&json!({ "branchFormat": "{key}" })), "{key}");
    }

    #[test]
    fn a_long_title_is_cut_at_a_word() {
        let s = slug("one two three four five six seven eight nine ten eleven");
        assert!(s.len() <= 40, "{s}");
        assert!(s.ends_with("eight"), "{s}");
    }
}
