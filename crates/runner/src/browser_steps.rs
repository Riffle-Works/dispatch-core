//! The browser steps an agent may ask for: data, never code. The agent
//! writes a JSON list to `.dispatch/browser.json`; the core checks every
//! step here and hands the checked list to its own runner
//! (`browser_runner.mjs`), which drives the browser. A `goto` names a path
//! on the preview, so no step can point the browser anywhere else (another
//! site, another local port, `file:`). Values in, values out.

use serde_json::{Map, Value, json};

/// The most steps one list may have.
pub const MAX_STEPS: usize = 100;
/// The most screenshots one list may take.
pub const MAX_SHOTS: usize = crate::shot_file::MAX_SHOTS;
/// The longest selector, text or key.
const MAX_TEXT: usize = 1000;
/// The longest `goto` path.
const MAX_PATH: usize = 2048;
/// How long one step may take in the browser.
pub const STEP_TIMEOUT_MS: u64 = 15_000;

/// One step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Open a path on the preview (`/settings?tab=2`).
    Goto(String),
    Click(String),
    Fill {
        selector: String,
        text: String,
    },
    /// Press a key (`Enter`, `Control+K`).
    Press(String),
    WaitFor(String),
    /// The first element `selector` matches contains `text`.
    ExpectText {
        selector: String,
        text: String,
    },
    /// Screenshot the page as `<name>.png`.
    Shot(String),
}

impl Step {
    /// How a person reads it, in a failure.
    pub fn label(&self) -> String {
        match self {
            Step::Goto(p) => format!("goto `{p}`"),
            Step::Click(s) => format!("click `{s}`"),
            Step::Fill { selector, .. } => format!("fill `{selector}`"),
            Step::Press(k) => format!("press `{k}`"),
            Step::WaitFor(s) => format!("waitFor `{s}`"),
            Step::ExpectText { selector, text } => format!("expectText `{selector}` `{text}`"),
            Step::Shot(n) => format!("shot `{n}`"),
        }
    }
}

const ACTIONS: [&str; 7] = [
    "goto",
    "click",
    "fill",
    "press",
    "waitFor",
    "expectText",
    "shot",
];

fn text(o: &Map<String, Value>, key: &str, at: usize) -> Result<String, String> {
    let v = o
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("step {at}: `{key}` is a string"))?;
    if v.is_empty() || v.chars().count() > MAX_TEXT || v.contains('\0') {
        return Err(format!("step {at}: `{key}` is 1 to {MAX_TEXT} characters"));
    }
    Ok(v.to_owned())
}

/// A path on the preview: it starts with one `/`, and has no scheme, host,
/// backslash or control character, so joined to the preview's origin it
/// stays there.
pub fn path_ok(p: &str) -> bool {
    p.starts_with('/')
        && !p.starts_with("//")
        && p.len() <= MAX_PATH
        && !p
            .chars()
            .any(|c| c == '\\' || c.is_control() || c.is_whitespace())
}

fn shot_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn one(v: &Value, at: usize) -> Result<Step, String> {
    let o = v
        .as_object()
        .ok_or_else(|| format!("step {at} is not an object"))?;
    if let Some(k) = o
        .keys()
        .find(|k| !ACTIONS.contains(&k.as_str()) && k.as_str() != "text")
    {
        return Err(format!("step {at}: `{k}` is not a step"));
    }
    let actions: Vec<&str> = ACTIONS
        .iter()
        .copied()
        .filter(|a| o.contains_key(*a))
        .collect();
    let [action] = actions[..] else {
        return Err(format!(
            "step {at} names {} actions; it names one of {}",
            actions.len(),
            ACTIONS.join(", ")
        ));
    };
    let wants_text = matches!(action, "fill" | "expectText");
    match (wants_text, o.contains_key("text")) {
        (true, false) => return Err(format!("step {at}: `{action}` needs `text`")),
        (false, true) => {
            return Err(format!(
                "step {at}: `text` goes with `fill` and `expectText` only"
            ));
        }
        _ => {}
    }
    let step = match action {
        "goto" => {
            let p = text(o, "goto", at)?;
            if !path_ok(&p) {
                return Err(format!(
                    "step {at}: goto `{p}` is not a path on the preview (start it with one `/`; \
                     no scheme or host)"
                ));
            }
            Step::Goto(p)
        }
        "click" => Step::Click(text(o, "click", at)?),
        "fill" => Step::Fill {
            selector: text(o, "fill", at)?,
            text: text(o, "text", at)?,
        },
        "press" => Step::Press(text(o, "press", at)?),
        "waitFor" => Step::WaitFor(text(o, "waitFor", at)?),
        "expectText" => Step::ExpectText {
            selector: text(o, "expectText", at)?,
            text: text(o, "text", at)?,
        },
        _ => {
            let n = text(o, "shot", at)?;
            if !shot_name_ok(&n) {
                return Err(format!(
                    "step {at}: shot `{n}` is letters, digits, `-` and `_`, at most 64"
                ));
            }
            Step::Shot(n)
        }
    };
    Ok(step)
}

/// The steps in `.dispatch/browser.json`'s text, or why they are refused.
pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    let raw: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let list = raw.as_array().ok_or("a list of steps")?;
    if list.is_empty() || list.len() > MAX_STEPS {
        return Err(format!("1 to {MAX_STEPS} steps"));
    }
    let steps = list
        .iter()
        .enumerate()
        .map(|(i, v)| one(v, i + 1))
        .collect::<Result<Vec<_>, _>>()?;
    let mut shots: Vec<&str> = steps
        .iter()
        .filter_map(|s| match s {
            Step::Shot(n) => Some(n.as_str()),
            _ => None,
        })
        .collect();
    if shots.len() > MAX_SHOTS {
        return Err(format!("at most {MAX_SHOTS} shots"));
    }
    shots.sort_unstable();
    if let Some([twice, _]) = shots.windows(2).find(|w| w[0] == w[1]) {
        return Err(format!("shot `{twice}` is taken twice"));
    }
    Ok(steps)
}

/// `url`'s origin (`http://host:port`), the only one the browser may reach.
pub fn origin(url: &str) -> Option<String> {
    let (host, port, _) = crate::preview::parse_url(url)?;
    Some(format!("http://{host}:{port}"))
}

/// What the runner is given: where to start, the steps with each `goto`
/// made a URL on the preview, where shots go, and how long a step may take.
pub fn plan(steps: &[Step], start: &str, shots: &str) -> Result<Value, String> {
    let origin = origin(start).ok_or_else(|| format!("`{start}` is not an http:// URL"))?;
    let list: Vec<Value> = steps
        .iter()
        .map(|s| match s {
            Step::Goto(p) => json!({ "goto": format!("{origin}{p}") }),
            Step::Click(s) => json!({ "click": s }),
            Step::Fill { selector, text } => json!({ "fill": selector, "text": text }),
            Step::Press(k) => json!({ "press": k }),
            Step::WaitFor(s) => json!({ "waitFor": s }),
            Step::ExpectText { selector, text } => json!({ "expectText": selector, "text": text }),
            Step::Shot(n) => json!({ "shot": format!("{n}.png") }),
        })
        .collect();
    Ok(json!({
        "start": start,
        "steps": list,
        "shots": shots,
        "timeoutMs": STEP_TIMEOUT_MS,
    }))
}

/// What the runner printed, read: `Ok` when it said it finished, or the
/// failure a person reads, naming the step.
pub fn verdict(stdout: &str, steps: &[Step]) -> Result<(), String> {
    let last = stdout.lines().rev().find_map(|l| {
        serde_json::from_str::<Value>(l.trim())
            .ok()
            .filter(Value::is_object)
    });
    let Some(last) = last else {
        let tail: String = stdout.trim().chars().take(500).collect();
        return Err(format!(
            "the browser runner said nothing it could read: {tail}"
        ));
    };
    if last["done"] == true {
        return Ok(());
    }
    let failed = &last["failed"];
    let error = failed["error"].as_str().unwrap_or("no reason given");
    let n = failed["step"].as_u64().unwrap_or(0);
    let step = usize::try_from(n)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| steps.get(i));
    Err(match step {
        Some(s) => format!("step {n} ({}) failed: {error}", s.label()),
        None => format!("the browser did not start: {error}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> String {
        parse(text).unwrap_err()
    }

    #[test]
    fn a_step_list_is_read() {
        let steps = parse(
            r##"[{"goto":"/settings?tab=2"},{"click":"#save"},{"fill":"input[name=q]","text":"hi"},
                {"press":"Enter"},{"waitFor":".done"},{"expectText":"h1","text":"Saved"},
                {"shot":"settings-saved"}]"##,
        )
        .unwrap();
        assert_eq!(steps.len(), 7);
        assert_eq!(steps[0], Step::Goto("/settings?tab=2".into()));
        assert_eq!(steps[6], Step::Shot("settings-saved".into()));
    }

    #[test]
    fn a_goto_off_the_preview_is_refused() {
        for p in [
            "http://evil.example/x",
            "https://127.0.0.1:9999/",
            "//evil.example/x",
            "http://127.0.0.1:5432/",
            "javascript:alert(1)",
            "settings",
            "/\\evil.example",
            "/a b",
        ] {
            let why = refused(&json!([{ "goto": p }]).to_string());
            assert!(why.contains("not a path on the preview"), "{p}: {why}");
        }
    }

    #[test]
    fn a_file_url_is_refused() {
        for p in [
            "file:///etc/passwd",
            "file:///Users/me/.ssh/id_ed25519",
            "/file:x\n",
        ] {
            let why = refused(&json!([{ "goto": p }]).to_string());
            assert!(why.contains("not a path on the preview"), "{p}: {why}");
        }
        assert!(
            path_ok("/file:x"),
            "a path that only looks like one stays on the preview"
        );
    }

    #[test]
    fn malformed_lists_are_refused_with_the_step() {
        assert!(refused("{}").contains("a list"));
        assert!(refused("[]").contains("1 to"));
        assert!(refused(r#"[{"eval":"x"}]"#).contains("`eval` is not a step"));
        assert!(refused(r##"[{"click":"#a","goto":"/"}]"##).contains("names 2 actions"));
        assert!(refused(r##"[{"click":"#a","text":"x"}]"##).contains("`text` goes with"));
        assert!(refused(r##"[{"fill":"#a"}]"##).contains("`fill` needs `text`"));
        assert!(refused(r#"[{"shot":"../a"}]"#).contains("letters, digits"));
        assert!(refused(r#"[{"shot":"a"},{"shot":"a"}]"#).contains("taken twice"));
        let many: Vec<Value> = (0..=MAX_SHOTS)
            .map(|i| json!({ "shot": format!("s{i}") }))
            .collect();
        assert!(refused(&Value::from(many).to_string()).contains("at most"));
    }

    #[test]
    fn the_plan_puts_every_goto_on_the_preview() {
        let steps = parse(r#"[{"goto":"/a?b=1"},{"shot":"home"}]"#).unwrap();
        let p = plan(&steps, "http://127.0.0.1:4100/", "/tmp/shots").unwrap();
        assert_eq!(p["steps"][0]["goto"], "http://127.0.0.1:4100/a?b=1");
        assert_eq!(p["steps"][1]["shot"], "home.png");
        assert_eq!(p["start"], "http://127.0.0.1:4100/");
        assert_eq!(
            origin("http://localhost/x").as_deref(),
            Some("http://localhost:80")
        );
        assert!(plan(&steps, "file:///x", "/s").is_err());
    }

    #[test]
    fn the_runners_verdict_names_the_failed_step() {
        let steps = parse(r##"[{"goto":"/"},{"click":"#missing"}]"##).unwrap();
        assert_eq!(verdict("noise\n{\"done\":true}\n", &steps), Ok(()));
        let why = verdict(
            "{\"failed\":{\"step\":2,\"error\":\"Timeout 15000ms exceeded\"}}\n",
            &steps,
        )
        .unwrap_err();
        assert_eq!(
            why,
            "step 2 (click `#missing`) failed: Timeout 15000ms exceeded"
        );
        let none = verdict(
            "{\"failed\":{\"step\":0,\"error\":\"no playwright\"}}",
            &steps,
        );
        assert_eq!(none, Err("the browser did not start: no playwright".into()));
        assert!(verdict("", &steps).unwrap_err().contains("said nothing"));
    }
}
