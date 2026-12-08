//! People by email, then by Linear id: each Linear member is a person here.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{Have, HavePerson, Plan, Step};
use crate::linear::export::Export;

/// A handle made from an email or a name: lower case letters, digits,
/// `.`, `_` and `-`, starting with a letter or digit.
fn handle_from(email: &str, name: &str) -> String {
    let base = email
        .split('@')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    let h: String = base
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let h = h
        .trim_matches(|c: char| !c.is_ascii_alphanumeric())
        .to_owned();
    if h.is_empty() { "person".into() } else { h }
}

/// People by email (then by Linear id): each Linear member is a person
/// here, its handle answered by Linear user id.
pub(super) fn people(export: &Export, have: &Have, out: &mut Plan) -> BTreeMap<String, String> {
    let mut by_user = BTreeMap::new();
    let mut taken: BTreeSet<String> = have.people.iter().map(|p| p.handle.clone()).collect();
    let (mut present, mut planned) = (0, 0);
    for p in &export.people {
        let same_email = |h: &&HavePerson| {
            !p.email.is_empty()
                && h.email
                    .as_deref()
                    .is_some_and(|e| e.eq_ignore_ascii_case(&p.email))
        };
        let found = have.people.iter().find(same_email).or_else(|| {
            have.people
                .iter()
                .find(|h| h.linear.as_deref() == Some(p.id.as_str()))
        });
        let name = if p.name.is_empty() {
            &p.display_name
        } else {
            &p.name
        };
        let handle = if let Some(h) = found {
            present += 1;
            if h.linear.as_deref() != Some(p.id.as_str()) {
                planned += 1;
                out.steps.push(Step::Person {
                    handle: h.handle.clone(),
                    exists: true,
                    params: json!({ "who": h.handle, "linear": p.id }),
                });
            }
            h.handle.clone()
        } else {
            let base = handle_from(&p.email, name);
            let mut handle = base.clone();
            let mut n = 2;
            while taken.contains(&handle) {
                handle = format!("{base}-{n}");
                n += 1;
            }
            taken.insert(handle.clone());
            planned += 1;
            let mut params = json!({ "handle": handle, "name": name, "linear": p.id });
            if !p.email.is_empty() {
                params["email"] = Value::from(p.email.as_str());
            }
            if let Some(a) = p
                .avatar_url
                .as_deref()
                .filter(|a| a.starts_with("https://"))
            {
                params["avatar"] = Value::from(a);
            }
            out.steps.push(Step::Person {
                handle: handle.clone(),
                exists: false,
                params,
            });
            handle
        };
        out.people.insert(handle.clone(), p.id.clone());
        by_user.insert(p.id.clone(), handle);
    }
    out.count("people", export.people.len(), present, planned);
    by_user
}
