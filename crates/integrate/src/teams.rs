//! A Linear workspace's teams, and finding the one a person meant by its
//! id, key (`ENG`) or name.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::http::Http;
use crate::linear::Linear;
use crate::tracker::Result;

/// One Linear team.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub id: String,
    /// The short key issues carry, like `ENG` in `ENG-12`.
    pub key: String,
    pub name: String,
}

impl<H: Http> Linear<H> {
    /// Every team the token can see, by key.
    pub fn teams(&self) -> Result<Vec<Team>> {
        let data = self.query(
            "query { teams(first: 250) { nodes { id key name } } }",
            &json!({}),
        )?;
        let text = |v: &serde_json::Value| v.as_str().unwrap_or("").to_owned();
        let mut teams: Vec<Team> = data["teams"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| Team {
                id: text(&t["id"]),
                key: text(&t["key"]),
                name: text(&t["name"]),
            })
            .collect();
        teams.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(teams)
    }
}

/// Whether `text` is a Linear id (a UUID), which is used as given.
pub fn is_id(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The teams as `KEY  Name` lines.
pub fn lines(teams: &[Team]) -> String {
    teams
        .iter()
        .map(|t| format!("{}  {}", t.key, t.name))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The team `wanted` names, by id, key or name (any case); with nothing
/// wanted, the only team. Otherwise why not, with the teams to pick from.
pub fn resolve(teams: &[Team], wanted: Option<&str>) -> std::result::Result<Team, String> {
    let wanted = wanted.map(str::trim).filter(|w| !w.is_empty());
    let Some(wanted) = wanted else {
        return match teams {
            [only] => Ok(only.clone()),
            [] => Err("this Linear workspace has no teams you can see".into()),
            _ => Err(format!(
                "this Linear workspace has {} teams; name one with --team:\n{}",
                teams.len(),
                lines(teams)
            )),
        };
    };
    let found = teams
        .iter()
        .find(|t| t.id == wanted)
        .or_else(|| teams.iter().find(|t| t.key.eq_ignore_ascii_case(wanted)));
    if let Some(team) = found {
        return Ok(team.clone());
    }
    let named: Vec<&Team> = teams
        .iter()
        .filter(|t| t.name.eq_ignore_ascii_case(wanted))
        .collect();
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "no Linear team has the id, key or name `{wanted}`; the teams are:\n{}",
            lines(teams)
        )),
        _ => Err(format!(
            "{} Linear teams are named `{wanted}`; name one by key:\n{}",
            named.len(),
            lines(teams)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Canned;

    fn team(id: &str, key: &str, name: &str) -> Team {
        Team {
            id: id.into(),
            key: key.into(),
            name: name.into(),
        }
    }

    #[test]
    fn a_team_is_found_by_id_key_or_name_and_the_only_one_needs_no_name() {
        let teams = [
            team("t-1", "ENG", "Engineering"),
            team("t-2", "DES", "Design"),
        ];
        assert_eq!(resolve(&teams, Some("t-2")).unwrap().key, "DES");
        assert_eq!(resolve(&teams, Some("eng")).unwrap().id, "t-1");
        assert_eq!(resolve(&teams, Some("design")).unwrap().id, "t-2");
        let only = [team("t-9", "OPS", "Ops")];
        assert_eq!(resolve(&only, None).unwrap().id, "t-9");
    }

    #[test]
    fn with_several_teams_and_none_named_the_refusal_lists_them() {
        let teams = [
            team("t-1", "ENG", "Engineering"),
            team("t-2", "DES", "Design"),
        ];
        let refused = resolve(&teams, None).unwrap_err();
        assert!(
            refused.contains("ENG  Engineering\nDES  Design"),
            "{refused}"
        );
        let unknown = resolve(&teams, Some("Sales")).unwrap_err();
        assert!(unknown.contains("ENG  Engineering"), "{unknown}");
        let twins = [team("a", "A", "Web"), team("b", "B", "Web")];
        assert!(resolve(&twins, Some("web")).unwrap_err().contains("by key"));
        assert!(resolve(&[], None).is_err());
    }

    #[test]
    fn only_a_uuid_is_taken_as_an_id_without_asking() {
        assert!(is_id("6f1c2a9e-0b7d-4c1e-9a55-2f3e4d5c6b7a"));
        assert!(!is_id("ENG"));
        assert!(!is_id("team-1"));
    }

    #[test]
    fn the_teams_are_read_and_sorted_by_key() {
        let http = Canned::new([(
            200,
            r#"{"data":{"teams":{"nodes":[{"id":"2","key":"OPS","name":"Ops"},{"id":"1","key":"ENG","name":"Engineering"}]}}}"#,
        )]);
        let teams = Linear::new(&http, "Bearer t", "").teams().unwrap();
        assert_eq!(lines(&teams), "ENG  Engineering\nOPS  Ops");
    }
}
