//! Reads a roadmap file from a repository, and the issues it lists in one paged
//! list. Nothing here writes to GitHub.

use std::collections::HashSet;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::{Gh, decode_text, encode_path, valid_repo};
use crate::roadmap::{IssueInfo, States};

/// Most pages of 100 issues read for one roadmap.
pub const MOST_PAGES: usize = 100;

const ISSUES: &str = "query($owner: String!, $name: String!, $after: String) {
repository(owner: $owner, name: $name) {
items: issues(first: 100, after: $after, orderBy: {field: CREATED_AT, direction: DESC}) {
pageInfo { hasNextPage endCursor }
nodes { number title state labels(first: 30) { nodes { name } }
closedByPullRequestsReferences(first: 5, includeClosedPrs: true) { nodes { number state } } }
} } }";

/// The issues read, and whether every wanted one was looked for.
#[derive(Debug, Default)]
pub struct Read {
    pub states: States,
    /// False when the page limit stopped the list early.
    pub complete: bool,
    /// Why the list was stopped before the next page, if it was.
    pub stopped: Option<String>,
}

fn issue_of(v: &Value) -> IssueInfo {
    let nodes = |field: &str| v[field]["nodes"].as_array().cloned().unwrap_or_default();
    IssueInfo {
        number: v["number"].as_u64().unwrap_or(0),
        title: v["title"].as_str().unwrap_or_default().to_string(),
        open: v["state"].as_str() == Some("OPEN"),
        labels: nodes("labels")
            .iter()
            .filter_map(|l| l["name"].as_str().map(str::to_string))
            .collect(),
        pulls: nodes("closedByPullRequestsReferences")
            .iter()
            .filter_map(|p| {
                let state = p["state"].as_str().unwrap_or_default().to_string();
                Some((p["number"].as_u64()?, state))
            })
            .collect(),
    }
}

impl Gh {
    /// The same connection, for another repository on the same host.
    pub fn for_repo(&self, repo: &str) -> Result<Gh> {
        if repo.is_empty() {
            return Ok(self.clone());
        }
        if !valid_repo(repo) {
            bail!("`{repo}` is not a repository name; use owner/name");
        }
        let mut gh = self.clone();
        gh.repo = match self.host_and_path() {
            (Some(host), _) if repo.matches('/').count() == 1 => format!("{host}/{repo}"),
            _ => repo.to_string(),
        };
        Ok(gh)
    }

    /// The text of a file; `git_ref` empty means the default branch.
    pub fn file_text(&self, path: &str, git_ref: &str) -> Result<String> {
        let path = path.trim_start_matches('/');
        let mut endpoint = format!("contents/{}", encode_path(path));
        if !git_ref.is_empty() {
            endpoint.push_str(&format!(
                "?ref={}",
                encode_path(git_ref).replace('/', "%2F")
            ));
        }
        let v: Value = match self.api_json("GET", &endpoint, None) {
            Ok(v) => v,
            Err(e) if e.to_string().contains("HTTP 404") => {
                let at = if git_ref.is_empty() {
                    String::new()
                } else {
                    format!(" at {git_ref}")
                };
                return Err(anyhow!(
                    "No file {path} in {}{at}, or no access to that repository.",
                    self.repo
                ));
            }
            Err(e) => return Err(e),
        };
        if v["type"].as_str() != Some("file") {
            bail!("{path} is not a file");
        }
        if v["encoding"].as_str() == Some("base64") {
            return decode_text(v["content"].as_str().unwrap_or_default());
        }
        // Files over 1 MB come back without inline content.
        let sha = v["sha"].as_str().context("GitHub returned no sha")?;
        self.blob_text(sha)
    }

    /// The listed issues, from one paged list of the repository's issues, newest
    /// first. It stops once every wanted issue is found or older issues follow,
    /// and before any page for which `hold` gives a reason.
    pub fn roadmap_issues(
        &self,
        wanted: &HashSet<u64>,
        most_pages: usize,
        hold: &dyn Fn() -> Option<String>,
    ) -> Result<Read> {
        let mut read = Read {
            states: States::new(),
            complete: true,
            stopped: None,
        };
        let Some(&oldest) = wanted.iter().min() else {
            return Ok(read);
        };
        let (_, repo) = self.host_and_path();
        let (owner, name) = repo
            .split_once('/')
            .context("repository name has no owner")?;
        let mut after: Option<String> = None;
        for _ in 0..most_pages {
            if let Some(why) = hold() {
                read.stopped = Some(why);
                return Ok(read);
            }
            let variables = json!({"owner": owner, "name": name, "after": after});
            let reply = self.graphql(ISSUES, variables)?;
            let page = &reply["data"]["repository"]["items"];
            let nodes = page["nodes"]
                .as_array()
                .context("unexpected GraphQL reply")?;
            let mut lowest = u64::MAX;
            for node in nodes {
                let issue = issue_of(node);
                lowest = lowest.min(issue.number);
                if wanted.contains(&issue.number) {
                    read.states.insert(issue.number, issue);
                }
            }
            after = (page["pageInfo"]["hasNextPage"] == true)
                .then(|| page["pageInfo"]["endCursor"].as_str().map(str::to_string))
                .flatten();
            let all_found = read.states.len() >= wanted.len();
            if after.is_none() || all_found || lowest < oldest {
                return Ok(read);
            }
        }
        read.complete = false;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_issue_with_its_pull_requests() {
        let node = json!({
            "number": 7, "title": "t", "state": "CLOSED",
            "labels": {"nodes": [{"name": "P1"}, {"name": "bug"}]},
            "closedByPullRequestsReferences": {"nodes": [{"number": 9, "state": "MERGED"}]},
        });
        let i = issue_of(&node);
        assert_eq!((i.number, i.open, i.priority()), (7, false, Some("P1")));
        assert_eq!(i.pulls, [(9, "MERGED".to_string())]);
    }

    #[test]
    fn other_repositories_stay_on_the_same_host() {
        let gh = Gh::fake("gh-not-used");
        assert_eq!(gh.for_repo("a/b").unwrap().repo, "a/b");
        assert_eq!(gh.for_repo("").unwrap().repo, "octo/demo");
        assert!(gh.for_repo("--x").is_err());
        let mut ghe = gh.clone();
        ghe.repo = "git.example.com/octo/demo".into();
        assert_eq!(ghe.for_repo("a/b").unwrap().repo, "git.example.com/a/b");
    }
}
