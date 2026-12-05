//! The long lists, fetched one page of 100 at a time. Issues and pull requests use
//! GraphQL cursors; runs and workflows use the numbered pages of the REST API. A
//! later page never fetches the earlier items again.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Gh, Issue, PullRequest, Run, Workflow};

/// Items in one page; the most GitHub hands out at once.
pub const PAGE: usize = 100;

const PEOPLE: &str = "author { __typename login }
labels(first: 100) { nodes { name color description } }
assignees(first: 100) { nodes { login } }";

/// One page of a list, and how to ask for the one after it.
#[derive(Debug)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// `None` once there is nothing more.
    pub next: Option<String>,
}

/// An item that can be recognised when GitHub repeats it on a later page.
pub trait Keyed {
    fn key(&self) -> u64;
}

impl Keyed for Issue {
    fn key(&self) -> u64 {
        self.number
    }
}

impl Keyed for PullRequest {
    fn key(&self) -> u64 {
        self.number
    }
}

impl Keyed for Run {
    fn key(&self) -> u64 {
        self.database_id
    }
}

impl Keyed for Workflow {
    fn key(&self) -> u64 {
        self.id
    }
}

/// Adds the items that are not in the list yet.
pub fn append<T: Keyed>(list: &mut Vec<T>, more: Vec<T>) {
    let mut seen: HashSet<u64> = list.iter().map(Keyed::key).collect();
    list.extend(more.into_iter().filter(|i| seen.insert(i.key())));
}

/// The first `pages` pages of a list, or all of it if it is shorter.
/// Also returns how many pages were read.
pub fn first_pages<T: Keyed>(
    pages: usize,
    mut fetch: impl FnMut(Option<&str>) -> Result<Page<T>>,
) -> Result<(Page<T>, usize)> {
    let mut all = Page {
        items: Vec::new(),
        next: None,
    };
    let mut read = 0;
    loop {
        let page = fetch(all.next.as_deref())?;
        append(&mut all.items, page.items);
        all.next = page.next;
        read += 1;
        if read >= pages || all.next.is_none() {
            return Ok((all, read));
        }
    }
}

fn query(pulls: bool) -> String {
    let (field, kind, extra) = if pulls {
        (
            "pullRequests",
            "PullRequestState",
            "headRefOid isDraft isCrossRepository headRefName baseRefName reviewDecision",
        )
    } else {
        ("issues", "IssueState", "createdAt")
    };
    format!(
        "query($owner: String!, $name: String!, $after: String, $states: [{kind}!]) {{
repository(owner: $owner, name: $name) {{
items: {field}(first: {PAGE}, after: $after, states: $states, orderBy: {{field: CREATED_AT, direction: DESC}}) {{
pageInfo {{ hasNextPage endCursor }}
nodes {{ number title state url updatedAt {PEOPLE} {extra} }}
}} }} }}"
    )
}

/// The states that a state filter of `gh issue list` or `gh pr list` stands for.
fn states(filter: &str, pulls: bool) -> Value {
    match filter {
        "open" => json!(["OPEN"]),
        "closed" if pulls => json!(["CLOSED", "MERGED"]),
        "closed" => json!(["CLOSED"]),
        "merged" => json!(["MERGED"]),
        _ => Value::Null,
    }
}

/// Gives a GraphQL node the shape that `gh ... list --json` uses.
fn flatten(node: &mut Value) {
    for field in ["labels", "assignees"] {
        let nodes = node[field]["nodes"].take();
        node[field] = if nodes.is_array() { nodes } else { json!([]) };
    }
    if node["author"]["__typename"] == "Bot"
        && let Some(login) = node["author"]["login"].as_str()
    {
        node["author"]["login"] = json!(format!("app/{login}"));
    }
}

fn connection<T: DeserializeOwned>(mut reply: Value) -> Result<Page<T>> {
    let page = &mut reply["data"]["repository"]["items"];
    let next = (page["pageInfo"]["hasNextPage"] == true)
        .then(|| page["pageInfo"]["endCursor"].as_str().map(str::to_string))
        .flatten();
    let Value::Array(nodes) = page["nodes"].take() else {
        anyhow::bail!("unexpected GraphQL reply");
    };
    let items = nodes
        .into_iter()
        .map(|mut node| {
            flatten(&mut node);
            serde_json::from_value(node).context("unexpected GraphQL reply")
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next })
}

/// A run as the REST API describes it.
pub(super) fn run_of(v: &Value, names: &HashMap<u64, String>) -> Run {
    let text = |field: &str| v[field].as_str().unwrap_or_default().to_string();
    let workflow = v["workflow_id"].as_u64().and_then(|id| names.get(&id));
    Run {
        database_id: v["id"].as_u64().unwrap_or(0),
        number: v["run_number"].as_u64().unwrap_or(0),
        display_title: text("display_title"),
        workflow_name: workflow.cloned().unwrap_or_else(|| text("name")),
        status: text("status"),
        conclusion: v["conclusion"].as_str().map(str::to_string),
        event: text("event"),
        head_branch: text("head_branch"),
        head_sha: text("head_sha"),
        created_at: text("created_at"),
        updated_at: text("updated_at"),
        url: text("html_url"),
        jobs: Vec::new(),
    }
}

/// Reads a numbered page: the array in `field`, and the number of the page after it.
pub(super) fn numbered(
    reply: &mut Value,
    field: &str,
    number: usize,
) -> Result<(Vec<Value>, Option<String>)> {
    let total = reply["total_count"].as_u64().unwrap_or(0);
    let Value::Array(items) = reply[field].take() else {
        anyhow::bail!("unexpected reply from GitHub");
    };
    let more = items.len() == PAGE && ((number * PAGE) as u64) < total;
    Ok((items, more.then(|| (number + 1).to_string())))
}

pub(super) fn page_number(after: Option<&str>) -> usize {
    after.and_then(|n| n.parse().ok()).unwrap_or(1)
}

impl Gh {
    fn connection_page<T: DeserializeOwned>(
        &self,
        pulls: bool,
        state: &str,
        after: Option<&str>,
    ) -> Result<Page<T>> {
        let (_, repo) = self.host_and_path();
        let (owner, name) = repo
            .split_once('/')
            .context("repository name has no owner")?;
        let variables = json!({
            "owner": owner, "name": name, "after": after, "states": states(state, pulls)
        });
        connection(self.graphql(&query(pulls), variables)?)
    }

    /// Newest first. `state` is `open`, `closed` or `all`.
    pub fn issues_page(&self, state: &str, after: Option<&str>) -> Result<Page<Issue>> {
        self.connection_page(false, state, after)
    }

    /// Newest first. `state` is `open`, `closed`, `merged` or `all`.
    pub fn pulls_page(&self, state: &str, after: Option<&str>) -> Result<Page<PullRequest>> {
        self.connection_page(true, state, after)
    }

    /// Names of the workflows, which runs are labelled with.
    pub fn workflow_names(&self) -> HashMap<u64, String> {
        // A run carries a name of its own, so failing here is not fatal.
        first_pages(usize::MAX, |after| self.workflows_page(after))
            .map(|(all, _)| all.items.into_iter().map(|w| (w.id, w.name)).collect())
            .unwrap_or_default()
    }

    /// Newest first, of every workflow or of one.
    pub fn runs_page(
        &self,
        workflow: Option<u64>,
        names: &HashMap<u64, String>,
        after: Option<&str>,
    ) -> Result<Page<Run>> {
        let number = page_number(after);
        let scope = workflow.map_or_else(String::new, |id| format!("workflows/{id}/"));
        let path = format!("actions/{scope}runs?per_page={PAGE}&page={number}");
        let mut reply: Value = self.api_json("GET", &path, None)?;
        let (items, next) = numbered(&mut reply, "workflow_runs", number)?;
        Ok(Page {
            items: items.iter().map(|v| run_of(v, names)).collect(),
            next,
        })
    }

    pub fn workflows_page(&self, after: Option<&str>) -> Result<Page<Workflow>> {
        let number = page_number(after);
        let path = format!("actions/workflows?per_page={PAGE}&page={number}");
        let mut reply: Value = self.api_json("GET", &path, None)?;
        let (items, next) = numbered(&mut reply, "workflows", number)?;
        Ok(Page {
            items: items
                .into_iter()
                .map(|v| serde_json::from_value(v).context("unexpected reply from GitHub"))
                .collect::<Result<_>>()?,
            next,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_graphql_page() {
        let reply = json!({"data": {"repository": {"items": {
            "pageInfo": {"hasNextPage": true, "endCursor": "abc"},
            "nodes": [{
                "number": 7, "title": "t", "state": "OPEN", "isDraft": true,
                "reviewDecision": null,
                "author": {"__typename": "Bot", "login": "dependabot"},
                "labels": {"nodes": [{"name": "P1", "color": "ff0000", "description": null}]},
                "assignees": {"nodes": []},
            }],
        }}}});
        let page: Page<PullRequest> = connection(reply).unwrap();
        assert_eq!(page.next.as_deref(), Some("abc"));
        let p = &page.items[0];
        assert_eq!((p.number, p.is_draft, p.labels.len()), (7, true, 1));
        assert_eq!(p.author.as_ref().unwrap().login, "app/dependabot");
    }

    #[test]
    fn numbered_pages_end_at_the_total() {
        let reply =
            |total: usize, count: usize| json!({"total_count": total, "items": vec![0; count]});
        let next = |mut v: Value, n| numbered(&mut v, "items", n).unwrap().1;
        assert_eq!(next(reply(250, 100), 1).as_deref(), Some("2"));
        assert_eq!(next(reply(250, 50), 3), None);
        assert_eq!(next(reply(200, 100), 2), None);
    }

    #[test]
    fn closed_pull_requests_include_merged_ones() {
        assert_eq!(states("closed", true), json!(["CLOSED", "MERGED"]));
        assert_eq!(states("closed", false), json!(["CLOSED"]));
        assert_eq!(states("all", true), Value::Null);
    }

    #[test]
    fn reads_several_pages_without_repeats() {
        let run = |id| Run {
            database_id: id,
            ..Default::default()
        };
        let (all, read) = first_pages(5, |after| {
            Ok(match after {
                None => Page {
                    items: vec![run(3), run(2)],
                    next: Some("2".into()),
                },
                Some(_) => Page {
                    items: vec![run(2), run(1)],
                    next: None,
                },
            })
        })
        .unwrap();
        assert_eq!(read, 2);
        assert_eq!(
            all.items.iter().map(Keyed::key).collect::<Vec<_>>(),
            [3, 2, 1]
        );
    }
}
