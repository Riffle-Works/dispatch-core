//! Everything a cutover brings from one Linear team (N1), read whole:
//! its people, labels and groups, workflow states, cycles, initiatives,
//! and every issue, archived ones too, with its number, relations,
//! attachments and comments (with threads and reactions).
//!
//! [`Export`] is plain data, so the import plan (`plan`) is decided from
//! values and tested from fixtures; `Linear::export` fills it from the API.

use serde_json::{Value, json};

use super::{Linear, api};
use crate::http::Http;
use crate::tracker::Result;

/// Issues read per page: kept small because each carries its comments.
const ISSUE_PAGE: usize = 25;
/// Pages walked per connection, so a runaway cursor cannot spin forever.
const MAX_PAGES: usize = 400;

mod documents;
mod types;

pub use documents::{document, scope_documents};
pub use types::{
    Attachment, Comment, Cycle, Document, Export, Initiative, Issue, Label, Person, Relation, State,
};

pub(crate) fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

pub(crate) fn opt(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn nodes(v: &Value) -> impl Iterator<Item = &Value> {
    v["nodes"].as_array().into_iter().flatten()
}

const ISSUE: &str = "id identifier number url title description priority estimate dueDate createdAt archivedAt state { name } assignee { id } creator { id } labels(first: 50) { nodes { name } } parent { id } project { id } projectMilestone { id } cycle { number } relations(first: 50) { nodes { type relatedIssue { id } } pageInfo { hasNextPage } } attachments(first: 50) { nodes { title url } } comments(first: 100) { nodes { id body createdAt user { id name } parent { id } reactionData } pageInfo { hasNextPage } }";

const INITIATIVE: &str = "id name description status targetDate parentInitiative { id } leadTeam { id } projects(first: 100, includeSubInitiatives: false) { nodes { id } }";

fn initiative(i: &Value) -> Initiative {
    Initiative {
        id: text(&i["id"]),
        name: text(&i["name"]),
        description: opt(&i["description"]),
        projects: nodes(&i["projects"]).map(|p| text(&p["id"])).collect(),
        parent: opt(&i["parentInitiative"]["id"]),
        status: opt(&i["status"]),
        target_date: opt(&i["targetDate"]),
        lead_team: opt(&i["leadTeam"]["id"]),
    }
}

/// An issue node as the export holds it.
pub(crate) fn issue(n: &Value, truncated: &mut Vec<String>) -> Issue {
    let key = text(&n["identifier"]);
    for list in ["relations", "comments"] {
        if n[list]["pageInfo"]["hasNextPage"] == true {
            truncated.push(format!("{key} {list}"));
        }
    }
    Issue {
        id: text(&n["id"]),
        number: n["number"].as_u64().unwrap_or(0),
        url: text(&n["url"]),
        title: text(&n["title"]),
        description: n["description"]
            .as_str()
            .unwrap_or("")
            .trim_end()
            .to_owned(),
        priority: n["priority"].as_i64().unwrap_or(0),
        estimate: n["estimate"].as_f64(),
        due_date: opt(&n["dueDate"]),
        state: text(&n["state"]["name"]),
        assignee: opt(&n["assignee"]["id"]),
        creator: opt(&n["creator"]["id"]),
        labels: nodes(&n["labels"]).map(|l| text(&l["name"])).collect(),
        parent: opt(&n["parent"]["id"]),
        project: opt(&n["project"]["id"]),
        milestone: opt(&n["projectMilestone"]["id"]),
        cycle: n["cycle"]["number"].as_u64(),
        created_at: text(&n["createdAt"]),
        archived_at: opt(&n["archivedAt"]),
        relations: nodes(&n["relations"])
            .map(|r| Relation {
                kind: text(&r["type"]),
                issue: text(&r["relatedIssue"]["id"]),
            })
            .collect(),
        attachments: nodes(&n["attachments"])
            .map(|a| Attachment {
                title: text(&a["title"]),
                url: text(&a["url"]),
            })
            .collect(),
        comments: nodes(&n["comments"]).map(comment).collect(),
        identifier: key,
    }
}

fn comment(c: &Value) -> Comment {
    // `reactionData` is a list of `{emoji, reactions: [...]}` (or a count).
    let reactions = c["reactionData"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let emoji = r["emoji"].as_str()?.to_owned();
            let count = r["reactions"]
                .as_array()
                .map(|a| a.len() as u64)
                .or_else(|| r["count"].as_u64())
                .unwrap_or(1);
            Some((emoji, count))
        })
        .collect();
    Comment {
        id: text(&c["id"]),
        body: text(&c["body"]),
        user: opt(&c["user"]["id"]),
        user_name: opt(&c["user"]["name"]),
        created_at: text(&c["createdAt"]),
        parent: opt(&c["parent"]["id"]),
        reactions,
    }
}

impl<H: Http> Linear<H> {
    /// Walk one connection to its end: `field` under `data` (a dotted
    /// path), `fields` per node.
    pub(crate) fn every(
        &self,
        root: &str,
        path: &[&str],
        fields: &str,
        page: usize,
        vars: &Value,
    ) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            // GraphQL refuses a declared variable it does not use.
            let mut decl = vec!["$after: String".to_owned()];
            let mut v = vars.clone();
            if path.first() == Some(&"team") {
                decl.push("$team: String!".into());
                v["team"] = Value::from(self.team.as_str());
            }
            if !root.is_empty() {
                decl.push(format!("$f: {root}"));
            }
            let args = format!(
                "(first: {page}, after: $after{}) {{ nodes {{ {fields} }} pageInfo {{ hasNextPage endCursor }} }}",
                filter_arg(root)
            );
            let q = format!("query({}) {{ {} }}", decl.join(", "), nest(path, &args));
            v["after"] = after.map_or(Value::Null, Value::from);
            let data = self.query(&q, &v)?;
            let mut at = &data;
            for p in path {
                at = &at[*p];
            }
            let before = out.len();
            out.extend(nodes(at).cloned());
            self.tell(path.last().unwrap_or(&""), out.len() - before)?;
            if at["pageInfo"]["hasNextPage"] != true {
                return Ok(out);
            }
            after = at["pageInfo"]["endCursor"].as_str().map(str::to_owned);
            if after.is_none() {
                return Ok(out);
            }
        }
        Err(api(format!("Linear kept paging {}", path.join("."))))
    }

    /// Every initiative this account may see, sub-initiatives included. The
    /// page is small because Linear weighs a query by its nested lists.
    pub(crate) fn all_initiatives(&self) -> Result<Vec<Initiative>> {
        let nodes = self.every("", &["initiatives"], INITIATIVE, 50, &json!({}))?;
        Ok(nodes.iter().map(initiative).collect())
    }

    /// The team's people, labels and workflow states.
    fn registry(&self, out: &mut Export, team_filter: &Value) -> Result<()> {
        let members = self.every(
            "",
            &["team", "members"],
            "id name displayName email avatarUrl",
            100,
            &json!({}),
        )?;
        out.people = members
            .iter()
            .map(|m| Person {
                id: text(&m["id"]),
                name: text(&m["name"]),
                display_name: text(&m["displayName"]),
                email: text(&m["email"]),
                avatar_url: opt(&m["avatarUrl"]),
            })
            .collect();
        let labels = self.every(
            "IssueLabelFilter",
            &["issueLabels"],
            "id name color description isGroup parent { id }",
            250,
            &json!({ "f": { "or": [ { "team": { "id": { "eq": self.team } } }, { "team": { "null": true } } ] } }),
        )?;
        out.labels = labels
            .iter()
            .map(|l| Label {
                id: text(&l["id"]),
                name: text(&l["name"]),
                color: opt(&l["color"]),
                description: opt(&l["description"]),
                is_group: l["isGroup"] == true,
                parent: opt(&l["parent"]["id"]),
            })
            .collect();
        let states = self.every(
            "WorkflowStateFilter",
            &["workflowStates"],
            "name type color description position",
            250,
            team_filter,
        )?;
        out.states = states
            .iter()
            .map(|s| State {
                name: text(&s["name"]),
                kind: super::state_type(&text(&s["type"])).to_owned(),
                color: opt(&s["color"]),
                description: opt(&s["description"]),
                position: s["position"].as_f64().unwrap_or(0.0),
            })
            .collect();
        out.states.sort_by(|a, b| a.position.total_cmp(&b.position));
        Ok(())
    }

    /// The whole team, for an import: see [`Export`].
    pub fn export(&self) -> Result<Export> {
        let team = self.query(
            "query($team: String!) { team(id: $team) { id key name } }",
            &json!({ "team": self.team }),
        )?;
        let team_filter = json!({ "f": { "team": { "id": { "eq": self.team } } } });
        let mut out = Export {
            key: text(&team["team"]["key"]),
            name: text(&team["team"]["name"]),
            team_id: text(&team["team"]["id"]),
            ..Export::default()
        };
        self.registry(&mut out, &team_filter)?;
        let cycles = self.every(
            "CycleFilter",
            &["cycles"],
            "number name description startsAt endsAt completedAt",
            100,
            &team_filter,
        )?;
        out.cycles = cycles
            .iter()
            .map(|c| Cycle {
                number: c["number"].as_u64().unwrap_or(0),
                name: opt(&c["name"]),
                description: opt(&c["description"]),
                starts_at: text(&c["startsAt"]),
                ends_at: text(&c["endsAt"]),
                completed_at: opt(&c["completedAt"]),
            })
            .collect();
        // The team's projects, so `scope_initiatives` keeps an initiative
        // of one even when none of the team's issues is in it yet.
        match self.every("", &["team", "projects"], "id", 100, &json!({})) {
            Ok(projects) => out.projects = projects.iter().map(|p| text(&p["id"])).collect(),
            Err(e) => out
                .unread
                .push(format!("the team's projects: {}", e.message)),
        }
        // Initiatives are the workspace's (`scope_initiatives` keeps the
        // team's). When they cannot be read the import goes on without them
        // and says why.
        match self.all_initiatives() {
            Ok(initiatives) => out.initiatives = initiatives,
            Err(e) => out.unread.push(format!("initiatives: {}", e.message)),
        }
        let issues = self.every("IssueFilter", &["issues"], ISSUE, ISSUE_PAGE, &team_filter)?;
        let mut truncated = Vec::new();
        out.issues = issues.iter().map(|n| issue(n, &mut truncated)).collect();
        out.truncated = truncated;
        scope_initiatives(&mut out);
        self.documents(&mut out);
        Ok(out)
    }
}

/// Keep the team's initiatives (see [`initiatives::ours`]), and of each only
/// the team's projects, so nothing of another team comes over.
///
/// [`initiatives::ours`]: crate::initiatives::ours
pub fn scope_initiatives(out: &mut Export) {
    let ours: std::collections::BTreeSet<&str> = out
        .issues
        .iter()
        .filter_map(|i| i.project.as_deref())
        .chain(out.projects.iter().map(String::as_str))
        .collect();
    let all = std::mem::take(&mut out.initiatives);
    let kept = crate::initiatives::ours(&all, &ours, &out.team_id);
    for mut i in all {
        if kept.contains(&i.id) {
            i.projects.retain(|p| ours.contains(p.as_str()));
            out.initiatives.push(i);
        } else {
            out.others_initiatives.push(i.name);
        }
    }
}

/// `a { b { tail } }` for a path `[a, b]`; the last gets the arguments.
fn nest(path: &[&str], tail: &str) -> String {
    match path {
        [] => String::new(),
        [last] => format!("{last}{tail}"),
        [first, rest @ ..] if *first == "team" => {
            format!("team(id: $team) {{ {} }}", nest(rest, tail))
        }
        [first, rest @ ..] => format!("{first} {{ {} }}", nest(rest, tail)),
    }
}

fn filter_arg(root: &str) -> &'static str {
    match root {
        "" => "",
        "IssueFilter" => ", filter: $f, includeArchived: true",
        _ => ", filter: $f",
    }
}
