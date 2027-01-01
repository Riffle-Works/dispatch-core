//! What `.dispatch/config.yml` says about the review beyond when it runs:
//! the project's own criteria (`review.criteria`), checked on every review,
//! and whether a critical finding stops the run (`review.gate`). Values in,
//! values out.

use serde::Deserialize;
use serde_json::Value;

/// The severities a criterion may carry, as the reviewer's findings do.
const SEVERITIES: &[&str] = &["critical", "important", "minor"];

/// One of the project's review criteria: what to check, how bad a miss is,
/// and (optionally) the paths whose change it is checked on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    pub name: String,
    pub prompt: String,
    pub severity: String,
    /// Globs, from the project's folder; empty checks it on every diff.
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Whether a review's findings can stop a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Gate {
    /// The verdict goes in the pull request's description; nothing stops.
    /// The default.
    #[default]
    Off,
    /// A critical finding stops the run before its pull request opens, and
    /// waits on the Overseer like failed checks.
    Critical,
}

/// `review.criteria` and `review.gate`, from a parsed config file.
pub fn read(raw: &Value) -> Result<(Vec<Criterion>, Gate), String> {
    let Some(Value::Object(review)) = raw.get("review") else {
        return Ok((Vec::new(), Gate::Off));
    };
    let criteria: Vec<Criterion> = match review.get("criteria") {
        None | Some(Value::Null) => Vec::new(),
        Some(c) => {
            serde_json::from_value(c.clone()).map_err(|e| format!("`review.criteria`: {e}"))?
        }
    };
    for (i, c) in criteria.iter().enumerate() {
        if c.name.trim().is_empty() || c.prompt.trim().is_empty() {
            return Err(format!(
                "`review.criteria[{i}]` needs a `name` and a `prompt`"
            ));
        }
        if !SEVERITIES.contains(&c.severity.as_str()) {
            return Err(format!(
                "`review.criteria[{i}].severity` is one of {}, not `{}`",
                SEVERITIES.join("|"),
                c.severity
            ));
        }
        if criteria[..i].iter().any(|o| o.name == c.name) {
            return Err(format!("`review.criteria` names `{}` twice", c.name));
        }
    }
    let gate = match review.get("gate") {
        None | Some(Value::Null | Value::Bool(false)) => Gate::Off,
        Some(Value::String(w)) if w == "off" || w == "none" => Gate::Off,
        Some(Value::String(w)) if w == "critical" => Gate::Critical,
        Some(other) => {
            return Err(format!("`review.gate` is critical or off, not `{other}`"));
        }
    };
    Ok((criteria, gate))
}

/// The criteria checked on a diff that changed `changed`: those with no
/// paths, and those whose paths it touches.
pub fn applying<'a>(criteria: &'a [Criterion], changed: &[String]) -> Vec<&'a Criterion> {
    criteria
        .iter()
        .filter(|c| c.paths.is_empty() || !home::paths::overlapping(&c.paths, changed).is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn criteria_and_gate_read_with_defaults() {
        assert_eq!(read(&Value::Null).unwrap(), (Vec::new(), Gate::Off));
        assert_eq!(
            read(&json!({ "review": true })).unwrap(),
            (Vec::new(), Gate::Off)
        );
        let (criteria, gate) = read(&json!({ "review": {
            "gate": "critical",
            "criteria": [
                { "name": "auth", "prompt": "Tokens expire.", "severity": "critical",
                  "paths": ["src/auth/**"] },
                { "name": "screenshots", "prompt": "UI changes carry before/after.",
                  "severity": "minor" },
            ],
        } }))
        .unwrap();
        assert_eq!(gate, Gate::Critical);
        assert_eq!(criteria.len(), 2);
        assert_eq!(criteria[0].paths, ["src/auth/**"]);
        assert_eq!(criteria[1].paths, Vec::<String>::new());
    }

    #[test]
    fn a_bad_criterion_or_gate_is_refused() {
        for bad in [
            json!({ "review": { "gate": "important" } }),
            json!({ "review": { "criteria": [{ "name": "a", "prompt": "p", "severity": "high" }] } }),
            json!({ "review": { "criteria": [{ "name": "", "prompt": "p", "severity": "minor" }] } }),
            json!({ "review": { "criteria": [{ "name": "a", "severity": "minor" }] } }),
            json!({ "review": { "criteria": [
                { "name": "a", "prompt": "p", "severity": "minor" },
                { "name": "a", "prompt": "q", "severity": "minor" },
            ] } }),
        ] {
            assert!(read(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_criterion_with_paths_applies_only_to_a_diff_that_touches_them() {
        let (criteria, _) = read(&json!({ "review": { "criteria": [
            { "name": "migrations", "prompt": "Has a down step.", "severity": "critical",
              "paths": ["migrations/**"] },
            { "name": "all", "prompt": "Tests.", "severity": "minor" },
        ] } }))
        .unwrap();
        let names = |changed: &[&str]| -> Vec<String> {
            let changed: Vec<String> = changed.iter().map(|s| (*s).to_owned()).collect();
            applying(&criteria, &changed)
                .iter()
                .map(|c| c.name.clone())
                .collect()
        };
        assert_eq!(names(&["migrations/001.sql"]), ["migrations", "all"]);
        assert_eq!(names(&["src/lib.rs"]), ["all"]);
    }
}
