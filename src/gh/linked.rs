//! Open pull requests with the issues they point at, and the labels of both, for
//! copying an issue's priority to its pull request.

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::Gh;
use super::pages::{Keyed, Page};

/// Issues looked up in one query.
pub const LOOKUP: usize = 50;

const OPEN_PULLS: &str = "query($owner: String!, $name: String!, $after: String) {
repository(owner: $owner, name: $name) {
items: pullRequests(first: 100, after: $after, states: [OPEN], orderBy: {field: UPDATED_AT, direction: DESC}) {
pageInfo { hasNextPage endCursor }
nodes { number body labels(first: 100) { nodes { name } }
closingIssuesReferences(first: 10) { nodes { number url labels(first: 50) { nodes { name } } } } }
} } }";

#[derive(Debug, Clone, Default)]
pub struct OpenPull {
    pub number: u64,
    pub body: String,
    pub labels: Vec<String>,
    /// Issues of this repository that GitHub says the pull request will close.
    pub closing: Vec<(u64, Vec<String>)>,
}

impl Keyed for OpenPull {
    fn key(&self) -> u64 {
        self.number
    }
}

fn names(v: &Value) -> Vec<String> {
    let nodes = v["labels"]["nodes"].as_array().into_iter().flatten();
    nodes
        .filter_map(|l| l["name"].as_str().map(str::to_string))
        .collect()
}

/// True if `url` is an issue (not a pull request) of the repository at `base`.
fn is_issue_of(url: &str, base: &str) -> bool {
    url.to_lowercase()
        .starts_with(&format!("{}/issues/", base.to_lowercase()))
}

fn open_pull(v: &Value, base: &str) -> OpenPull {
    let closing = v["closingIssuesReferences"]["nodes"].as_array();
    OpenPull {
        number: v["number"].as_u64().unwrap_or(0),
        body: v["body"].as_str().unwrap_or_default().to_string(),
        labels: names(v),
        closing: closing
            .into_iter()
            .flatten()
            .filter(|i| is_issue_of(i["url"].as_str().unwrap_or_default(), base))
            .filter_map(|i| Some((i["number"].as_u64()?, names(i))))
            .collect(),
    }
}

impl Gh {
    /// The web address of the repository, as issue URLs start.
    fn web_base(&self) -> String {
        let (host, repo) = self.host_and_path();
        format!("https://{}/{repo}", host.unwrap_or("github.com"))
    }

    /// Open pull requests, most recently updated first.
    pub fn open_pulls_page(&self, after: Option<&str>) -> Result<Page<OpenPull>> {
        let (_, repo) = self.host_and_path();
        let (owner, name) = repo
            .split_once('/')
            .context("repository name has no owner")?;
        let variables = json!({"owner": owner, "name": name, "after": after});
        let reply = self.graphql(OPEN_PULLS, variables)?;
        let page = &reply["data"]["repository"]["items"];
        let nodes = page["nodes"]
            .as_array()
            .context("unexpected GraphQL reply")?;
        let base = self.web_base();
        Ok(Page {
            items: nodes.iter().map(|n| open_pull(n, &base)).collect(),
            next: (page["pageInfo"]["hasNextPage"] == true)
                .then(|| page["pageInfo"]["endCursor"].as_str().map(str::to_string))
                .flatten(),
        })
    }

    /// Labels of the given issues. Numbers that are pull requests or do not exist
    /// are left out; a lookup by URL returns nothing for them instead of failing.
    pub fn issue_labels(&self, numbers: &[u64]) -> Result<HashMap<u64, Vec<String>>> {
        let base = self.web_base();
        let mut found = HashMap::new();
        for chunk in numbers.chunks(LOOKUP) {
            let fields: String = chunk
                .iter()
                .map(|n| {
                    format!(
                        "i{n}: resource(url: \"{base}/issues/{n}\") {{ ... on Issue {{ number url labels(first: 50) {{ nodes {{ name }} }} }} }}\n"
                    )
                })
                .collect();
            let reply = self.graphql(&format!("{{\n{fields}}}"), json!({}))?;
            for n in chunk {
                let issue = &reply["data"][format!("i{n}")];
                if is_issue_of(issue["url"].as_str().unwrap_or_default(), &base) {
                    found.insert(*n, names(issue));
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_closing_issues_of_this_repository() {
        let base = "https://github.com/octo/demo";
        let node = json!({
            "number": 9, "body": "Fixes #3",
            "labels": {"nodes": [{"name": "bug"}]},
            "closingIssuesReferences": {"nodes": [
                {"number": 3, "url": "https://github.com/Octo/Demo/issues/3",
                 "labels": {"nodes": [{"name": "P2"}]}},
                {"number": 4, "url": "https://github.com/other/repo/issues/4",
                 "labels": {"nodes": [{"name": "P0"}]}},
            ]},
        });
        let pull = open_pull(&node, base);
        assert_eq!(
            (pull.number, pull.labels.as_slice()),
            (9, &["bug".to_string()][..])
        );
        assert_eq!(pull.closing, [(3, vec!["P2".to_string()])]);
        assert!(!is_issue_of("https://github.com/octo/demo/pull/4", base));
    }
}
