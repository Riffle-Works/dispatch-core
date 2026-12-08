//! Linear's [`Workspace`]: the viewer, counts and plan, projects and
//! milestones, documents, search and lookup by key.

use serde_json::{Value, json};

use super::{ISSUE_FIELDS, Linear, api, issue};
use crate::http::Http;
use crate::merge::Values;
use crate::tracker::{Issue, Result};
use crate::workspace::{
    Container, ContainerKind, Counts, DocTarget, Document, TeamCount, Viewer, Workspace,
};

/// Pages of closed issues walked per team, at 250 each.
const CLOSED_PAGES: usize = 10;
/// Projects per page, and milestones read with each. Linear multiplies nested
/// page sizes into a query's cost, so both stay small to fit its limit.
const PROJECT_PAGE: usize = 25;
const NESTED_MILESTONES: usize = 50;
/// The most pages read for projects, and for one project's extra milestones.
const CONTAINER_PAGES: usize = 40;
const PROJECT_FIELDS: &str = "id name description updatedAt archivedAt";
const MILESTONE_FIELDS: &str = "id name description updatedAt archivedAt project { id }";

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

/// A project or milestone node as the sync sees it.
fn container(kind: ContainerKind, node: &Value, project: Option<&str>) -> Container {
    let mut values = Values::new();
    values.insert("title".into(), node["name"].clone());
    let body = node["description"].as_str().unwrap_or("").trim_end();
    values.insert("body".into(), Value::from(body));
    Container {
        id: text(&node["id"]),
        kind,
        project: project
            .map(str::to_owned)
            .or_else(|| node["project"]["id"].as_str().map(str::to_owned)),
        updated_at: text(&node["updatedAt"]),
        values,
        archived: !node["archivedAt"].is_null(),
    }
}

/// `title` and `body` as Linear's `name` and `description`.
fn container_input(values: &Values) -> serde_json::Map<String, Value> {
    let mut input = serde_json::Map::new();
    if let Some(title) = values.get("title") {
        input.insert("name".into(), title.clone());
    }
    if let Some(body) = values.get("body") {
        input.insert("description".into(), body.clone());
    }
    input
}

/// Whether `key` looks like an issue key: letters or digits, a dash, a
/// number. Anything else is never put in a request.
pub fn valid_key(key: &str) -> bool {
    let Some((team, n)) = key.split_once('-') else {
        return false;
    };
    !team.is_empty()
        && team.len() <= 16
        && team.bytes().all(|b| b.is_ascii_alphanumeric())
        && !n.is_empty()
        && n.len() <= 9
        && n.bytes().all(|b| b.is_ascii_digit())
}

impl<H: Http> Linear<H> {
    /// Closed issues in one team that are not archived: completed and
    /// canceled, and whether the count stopped short.
    fn closed(&self, team: &str) -> Result<(u64, u64, bool)> {
        let q = "query($f: IssueFilter, $after: String) { issues(filter: $f, after: $after, first: 250) { nodes { state { type } } pageInfo { hasNextPage endCursor } } }";
        let filter = json!({
            "team": { "id": { "eq": team } },
            "state": { "type": { "in": ["completed", "canceled"] } },
        });
        let (mut completed, mut canceled) = (0, 0);
        let mut after = Value::Null;
        for _ in 0..CLOSED_PAGES {
            let data = self.query(q, &json!({ "f": filter, "after": after }))?;
            for n in data["issues"]["nodes"].as_array().into_iter().flatten() {
                match n["state"]["type"].as_str() {
                    Some("completed") => completed += 1,
                    Some("canceled") => canceled += 1,
                    _ => {}
                }
            }
            if data["issues"]["pageInfo"]["hasNextPage"] != true {
                return Ok((completed, canceled, false));
            }
            after = data["issues"]["pageInfo"]["endCursor"].clone();
        }
        Ok((completed, canceled, true))
    }

    /// A project's milestones past the ones its page carried, read on their
    /// own so a project with many never inflates the projects query.
    fn more_milestones(
        &self,
        project: &str,
        mut after: Value,
        out: &mut Vec<Container>,
    ) -> Result<()> {
        let q = format!(
            "query($id: String!, $after: String) {{ project(id: $id) {{ projectMilestones(first: 250, after: $after) {{ nodes {{ {MILESTONE_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }} }}"
        );
        for _ in 0..CONTAINER_PAGES {
            let data = self.query(&q, &json!({ "id": project, "after": after }))?;
            let page = &data["project"]["projectMilestones"];
            for m in page["nodes"].as_array().into_iter().flatten() {
                out.push(container(ContainerKind::Milestone, m, Some(project)));
            }
            if page["pageInfo"]["hasNextPage"] != true {
                break;
            }
            after = page["pageInfo"]["endCursor"].clone();
        }
        Ok(())
    }
}

impl<H: Http> Workspace for Linear<H> {
    fn viewer(&self) -> Result<Viewer> {
        let data = self.query(
            "query { viewer { id name } organization { id name } }",
            &json!({}),
        )?;
        let id = text(&data["viewer"]["id"]);
        if id.is_empty() {
            return Err(api("Linear did not say who the token belongs to"));
        }
        Ok(Viewer {
            id,
            name: text(&data["viewer"]["name"]),
            organization_id: text(&data["organization"]["id"]),
            organization_name: text(&data["organization"]["name"]),
        })
    }

    fn counts(&self) -> Result<Counts> {
        let data = self.query(
            "query { teams(first: 250) { nodes { id name issueCount(includeArchived: false) } } }",
            &json!({}),
        )?;
        let mut counts = Counts::default();
        for t in data["teams"]["nodes"].as_array().into_iter().flatten() {
            let id = text(&t["id"]);
            let (completed, canceled, truncated) = self.closed(&id)?;
            counts.truncated |= truncated;
            counts.teams.push(TeamCount {
                name: text(&t["name"]),
                active: t["issueCount"].as_u64().unwrap_or(0),
                completed,
                canceled,
                id,
            });
        }
        // Reading the plan can be refused to a member; then it is unknown.
        counts.free = self
            .query(
                "query { organization { subscription { type } } }",
                &json!({}),
            )
            .ok()
            .map(|d| d["organization"]["subscription"].is_null());
        Ok(counts)
    }

    fn containers(&self) -> Result<Vec<Container>> {
        let q = format!(
            "query($id: String!, $after: String) {{ team(id: $id) {{ projects(first: {PROJECT_PAGE}, after: $after, includeArchived: true) {{ nodes {{ {PROJECT_FIELDS} projectMilestones(first: {NESTED_MILESTONES}) {{ nodes {{ {MILESTONE_FIELDS} }} pageInfo {{ hasNextPage endCursor }} }} }} pageInfo {{ hasNextPage endCursor }} }} }} }}"
        );
        let mut out = Vec::new();
        let mut after = Value::Null;
        for _ in 0..CONTAINER_PAGES {
            let data = self.query(&q, &json!({ "id": self.team(), "after": after }))?;
            let projects = &data["team"]["projects"];
            for p in projects["nodes"].as_array().into_iter().flatten() {
                let project = container(ContainerKind::Project, p, None);
                let pid = project.id.clone();
                out.push(project);
                let milestones = &p["projectMilestones"];
                for m in milestones["nodes"].as_array().into_iter().flatten() {
                    out.push(container(ContainerKind::Milestone, m, Some(&pid)));
                }
                if milestones["pageInfo"]["hasNextPage"] == true {
                    let cursor = milestones["pageInfo"]["endCursor"].clone();
                    self.more_milestones(&pid, cursor, &mut out)?;
                }
            }
            if projects["pageInfo"]["hasNextPage"] != true {
                break;
            }
            after = projects["pageInfo"]["endCursor"].clone();
        }
        Ok(out)
    }

    fn create_container(
        &self,
        kind: ContainerKind,
        project: Option<&str>,
        values: &Values,
    ) -> Result<Container> {
        let mut input = container_input(values);
        let (q, field) = match kind {
            ContainerKind::Project => {
                input.insert("teamIds".into(), json!([self.team()]));
                (
                    format!(
                        "mutation($i: ProjectCreateInput!) {{ projectCreate(input: $i) {{ project {{ {PROJECT_FIELDS} }} }} }}"
                    ),
                    ("projectCreate", "project"),
                )
            }
            ContainerKind::Milestone => {
                let project =
                    project.ok_or_else(|| api("a milestone needs the project it sits in"))?;
                input.insert("projectId".into(), Value::from(project));
                (
                    format!(
                        "mutation($i: ProjectMilestoneCreateInput!) {{ projectMilestoneCreate(input: $i) {{ projectMilestone {{ {MILESTONE_FIELDS} }} }} }}"
                    ),
                    ("projectMilestoneCreate", "projectMilestone"),
                )
            }
        };
        let data = self.query(&q, &json!({ "i": input }))?;
        Ok(container(kind, &data[field.0][field.1], project))
    }

    fn update_container(
        &self,
        kind: ContainerKind,
        id: &str,
        values: &Values,
    ) -> Result<Container> {
        let (q, field) = match kind {
            ContainerKind::Project => (
                format!(
                    "mutation($id: String!, $i: ProjectUpdateInput!) {{ projectUpdate(id: $id, input: $i) {{ project {{ {PROJECT_FIELDS} }} }} }}"
                ),
                ("projectUpdate", "project"),
            ),
            ContainerKind::Milestone => (
                format!(
                    "mutation($id: String!, $i: ProjectMilestoneUpdateInput!) {{ projectMilestoneUpdate(id: $id, input: $i) {{ projectMilestone {{ {MILESTONE_FIELDS} }} }} }}"
                ),
                ("projectMilestoneUpdate", "projectMilestone"),
            ),
        };
        let data = self.query(&q, &json!({ "id": id, "i": container_input(values) }))?;
        Ok(container(kind, &data[field.0][field.1], None))
    }

    fn create_document(&self, title: &str, content: &str, target: &DocTarget) -> Result<Document> {
        let mut input = json!({ "title": title, "content": content });
        match target {
            DocTarget::Project(id) => input["projectId"] = Value::from(id.as_str()),
            DocTarget::Issue(id) => input["issueId"] = Value::from(id.as_str()),
        }
        let data = self.query(
            "mutation($i: DocumentCreateInput!) { documentCreate(input: $i) { document { id url } } }",
            &json!({ "i": input }),
        )?;
        let d = &data["documentCreate"]["document"];
        let id = text(&d["id"]);
        if id.is_empty() {
            return Err(api("Linear made no document"));
        }
        Ok(Document {
            id,
            url: text(&d["url"]),
        })
    }

    fn search(&self, query: &str) -> Result<Vec<Issue>> {
        let q = format!(
            "query($t: String!, $f: IssueFilter) {{ searchIssues(term: $t, filter: $f, first: 25) {{ nodes {{ {ISSUE_FIELDS} }} }} }}"
        );
        let data = self.query(
            &q,
            &json!({ "t": query, "f": { "team": { "id": { "eq": self.team() } } } }),
        )?;
        Ok(data["searchIssues"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(issue)
            .collect())
    }

    fn by_key(&self, key: &str) -> Result<Option<Issue>> {
        if !valid_key(key) {
            return Err(api(format!("`{key}` is not an issue key like ENG-12")));
        }
        // A key names an issue in any team the token can see; one outside
        // this connection's team is not found here.
        let q =
            format!("query($id: String!) {{ issue(id: $id) {{ {ISSUE_FIELDS} team {{ id }} }} }}");
        match self.query(&q, &json!({ "id": key })) {
            Ok(data) if data["issue"]["team"]["id"].as_str() != Some(self.team()) => Ok(None),
            Ok(data) if data["issue"].is_object() => Ok(Some(issue(&data["issue"]))),
            Ok(_) => Ok(None),
            Err(e) if e.message.contains("not found") => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn state_names(&self) -> Result<Vec<String>> {
        let data = self.query(
            "query($f: WorkflowStateFilter) { workflowStates(filter: $f, first: 250) { nodes { name } } }",
            &json!({ "f": { "team": { "id": { "eq": self.team() } } } }),
        )?;
        Ok(data["workflowStates"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n["name"].as_str().map(str::to_owned))
            .collect())
    }

    fn export(&self) -> Result<super::export::Export> {
        Linear::export(self)
    }
}
