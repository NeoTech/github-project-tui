//! Bulk issue and pull request history for the statistics pane, via GraphQL.
//! It carries what `gh issue list` lacks: who closed an item and how its author
//! relates to the repository.

use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::Gh;
use crate::stats::{Item, Live, Snapshot, State, Verdict, epoch, now};

/// Items per request; halved when GitHub times out on a heavy page.
const PAGE_SIZE: usize = 40;
const SMALLEST_PAGE: usize = 5;

/// Pull request fields only the live view needs. They are costly for GitHub to
/// compute, so history queries leave them out.
const LIVE: &str = "reviewDecision mergeable
reviewRequests(first: 10) { nodes { requestedReviewer { ... on User { login } ... on Team { name } } } }
latestReviews(first: 10) { nodes { state submittedAt author { __typename login } } }
commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }";

const COMMON: &str = "number title url state createdAt updatedAt closedAt authorAssociation
author { __typename login }
labels(first: 20) { nodes { name } }
assignees(first: 10) { nodes { login } }
comments(first: 10) { nodes { createdAt author { __typename login } } }
timelineItems(last: 1, itemTypes: [CLOSED_EVENT]) { nodes { ... on ClosedEvent { actor { login } } } }";

fn query(pulls: bool, live: bool) -> String {
    let (field, kind, extra) = if pulls {
        (
            "pullRequests",
            "PullRequestState",
            "isDraft mergedAt mergedBy { login }
reviews(first: 10) { nodes { submittedAt author { __typename login } } }
closingIssuesReferences(first: 10) { nodes { number } }",
        )
    } else {
        ("issues", "IssueState", "stateReason")
    };
    let live = if live { LIVE } else { "" };
    format!(
        "query($owner: String!, $name: String!, $size: Int!, $after: String, $states: [{kind}!]) {{
viewer {{ login }}
repository(owner: $owner, name: $name) {{
items: {field}(first: $size, after: $after, states: $states, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{
pageInfo {{ hasNextPage endCursor }}
nodes {{ {COMMON} {extra} {live} }}
}} }} }}"
    )
}

/// Failures that a smaller page is likely to avoid.
fn is_timeout(e: &anyhow::Error) -> bool {
    let text = e.to_string().to_lowercase();
    ["http 502", "http 504", "timeout", "something went wrong"]
        .iter()
        .any(|s| text.contains(s))
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn time(v: &Value) -> Option<i64> {
    v.as_str().and_then(epoch)
}

fn is_bot(author: &Value) -> bool {
    author["__typename"] == "Bot"
        || author["login"]
            .as_str()
            .is_some_and(|l| l.ends_with("[bot]"))
}

fn each<'a>(v: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    v[field]["nodes"].as_array().into_iter().flatten()
}

pub fn parse_item(v: &Value, pull: bool) -> Item {
    let author = text(&v["author"]["login"]);
    // The earliest comment or review by a person other than the author.
    let answers = |field: &str, stamp: &str| {
        each(v, field)
            .filter(|c| !is_bot(&c["author"]) && text(&c["author"]["login"]) != author)
            .filter_map(|c| time(&c[stamp]))
            .min()
    };
    let first_review = answers("reviews", "submittedAt");
    let first_response = [answers("comments", "createdAt"), first_review]
        .into_iter()
        .flatten()
        .min();
    let state = match v["state"].as_str() {
        Some("OPEN") => State::Open,
        Some("MERGED") => State::Merged,
        _ if v["stateReason"] == "NOT_PLANNED" || pull => State::Dropped,
        _ => State::Done,
    };
    let closer = if state == State::Merged {
        v["mergedBy"]["login"].as_str()
    } else if state == State::Open {
        None
    } else {
        each(v, "timelineItems")
            .filter_map(|e| e["actor"]["login"].as_str())
            .last()
    };
    let mut reviewers: Vec<String> = each(v, "reviews")
        .filter(|r| !is_bot(&r["author"]))
        .map(|r| text(&r["author"]["login"]))
        .filter(|l| !l.is_empty() && *l != author)
        .collect();
    reviewers.sort();
    reviewers.dedup();
    Item {
        pull,
        number: v["number"].as_u64().unwrap_or(0),
        title: text(&v["title"]),
        url: text(&v["url"]),
        state,
        draft: v["isDraft"].as_bool().unwrap_or(false),
        bot: is_bot(&v["author"]),
        association: text(&v["authorAssociation"]),
        labels: each(v, "labels").map(|l| text(&l["name"])).collect(),
        assignees: each(v, "assignees").map(|l| text(&l["login"])).collect(),
        closer: closer.map(str::to_string),
        reviewers,
        mergeable: text(&v["mergeable"]),
        decision: text(&v["reviewDecision"]),
        checks: each(v, "commits")
            .map(|c| text(&c["commit"]["statusCheckRollup"]["state"]))
            .last()
            .unwrap_or_default(),
        requested: each(v, "reviewRequests")
            .filter_map(|r| {
                let who = &r["requestedReviewer"];
                who["login"].as_str().or(who["name"].as_str())
            })
            .map(str::to_string)
            .collect(),
        verdicts: each(v, "latestReviews")
            .filter(|r| !is_bot(&r["author"]))
            .map(|r| Verdict {
                by: text(&r["author"]["login"]),
                state: text(&r["state"]),
                at: time(&r["submittedAt"]).unwrap_or(0),
            })
            .collect(),
        closes: each(v, "closingIssuesReferences")
            .filter_map(|n| n["number"].as_u64())
            .collect(),
        created: time(&v["createdAt"]).unwrap_or(0),
        updated: time(&v["updatedAt"]).unwrap_or(0),
        closed: time(&v["mergedAt"]).or_else(|| time(&v["closedAt"])),
        first_response,
        first_review,
        author,
    }
}

struct Fetched {
    items: Vec<Item>,
    /// Set when the page limit stopped the query: how far back it got.
    cut_at: Option<i64>,
    /// Login of the signed-in user.
    viewer: String,
}

impl Gh {
    pub(super) fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let (host, _) = self.host_and_path();
        let mut args = vec!["api", "graphql", "--input", "-"];
        if let Some(h) = host {
            args.extend(["--hostname", h]);
        }
        let body = json!({"query": query, "variables": variables}).to_string();
        let out = super::exec(&self.program, &args, Some(body.as_bytes()))?;
        super::parse(&out)
    }

    /// Pages through items, newest update first, until they are older than `since`.
    fn history(
        &self,
        limit: usize,
        pulls: bool,
        only_open: bool,
        since: Option<i64>,
        progress: Option<&AtomicUsize>,
    ) -> Result<Fetched> {
        let (_, repo) = self.host_and_path();
        let (owner, name) = repo
            .split_once('/')
            .context("repository name has no owner")?;
        let query = query(pulls, pulls && progress.is_none());
        let mut size = PAGE_SIZE;
        let states = only_open.then(|| json!(["OPEN"]));
        let mut after = Value::Null;
        let mut items: Vec<Item> = Vec::new();
        let mut viewer = String::new();
        while items.len() < limit {
            let variables = json!({
                "owner": owner, "name": name, "size": size, "after": after, "states": states
            });
            let v = match self.graphql(&query, variables) {
                Ok(v) => v,
                Err(e) if size > SMALLEST_PAGE && is_timeout(&e) => {
                    size = (size / 2).max(SMALLEST_PAGE);
                    continue;
                }
                Err(e) => return Err(e),
            };
            viewer = text(&v["data"]["viewer"]["login"]);
            let page = &v["data"]["repository"]["items"];
            let nodes = page["nodes"]
                .as_array()
                .context("unexpected GraphQL reply")?;
            items.extend(nodes.iter().map(|n| parse_item(n, pulls)));
            if let Some(count) = progress {
                count.fetch_add(nodes.len(), Ordering::Relaxed);
            }
            let past = since.is_some_and(|s| items.last().is_some_and(|i| i.updated < s));
            if past || page["pageInfo"]["hasNextPage"] != true {
                return Ok(Fetched {
                    items,
                    cut_at: None,
                    viewer,
                });
            }
            after = page["pageInfo"]["endCursor"].clone();
        }
        let cut_at = items.last().map(|i| i.updated);
        Ok(Fetched {
            items,
            cut_at,
            viewer,
        })
    }

    /// Everything open, plus everything touched since `since`.
    /// `progress` counts the items received so far.
    pub fn snapshot(&self, since: i64, limit: usize, progress: &AtomicUsize) -> Result<Snapshot> {
        let results = std::thread::scope(|scope| {
            let jobs = [(false, true), (true, true), (false, false), (true, false)].map(
                |(pulls, open)| {
                    scope.spawn(move || {
                        self.history(limit, pulls, open, (!open).then_some(since), Some(progress))
                    })
                },
            );
            jobs.map(|j| {
                j.join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("query thread failed")))
            })
        });
        let mut snapshot = Snapshot {
            since,
            ..Default::default()
        };
        let mut seen = std::collections::HashSet::new();
        for (index, result) in results.into_iter().enumerate() {
            let fetched = result?;
            if let Some(cut) = fetched.cut_at {
                if index < 2 {
                    snapshot.open_cut = true;
                } else {
                    snapshot.since = snapshot.since.max(cut);
                }
            }
            snapshot.items.extend(
                fetched
                    .items
                    .into_iter()
                    .filter(|i| seen.insert((i.pull, i.number))),
            );
        }
        Ok(snapshot)
    }

    /// Open pull requests and recent runs: small enough to poll.
    pub fn live(&self, limit: usize) -> Result<Live> {
        let (pulls, runs) = std::thread::scope(|scope| {
            let runs = scope.spawn(|| self.runs(60, None));
            let pulls = self.history(limit, true, true, None, None);
            let runs = runs
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("query thread failed")));
            (pulls, runs)
        });
        let pulls = pulls?;
        // Repositories without Actions still have pull requests to show.
        let (runs, runs_error) = match runs {
            Ok(runs) => (runs, None),
            Err(e) => (Vec::new(), Some(format!("{e:#}"))),
        };
        Ok(Live {
            cut: pulls.cut_at.is_some(),
            pulls: pulls.items,
            viewer: pulls.viewer,
            runs,
            runs_error,
            fetched: now(),
        })
    }
}
