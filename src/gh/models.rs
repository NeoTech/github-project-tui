//! Data returned by `gh`. Field names follow the JSON that `gh` emits.

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct User {
    #[serde(default)]
    pub login: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Label {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Comment {
    pub author: Option<User>,
    pub body: String,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub body: String,
    pub url: String,
    pub author: Option<User>,
    pub labels: Vec<Label>,
    pub assignees: Vec<User>,
    pub comments: Vec<Comment>,
    pub updated_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Review {
    pub author: Option<User>,
    pub body: String,
    pub state: String,
}

/// A status check; GitHub mixes check runs and legacy commit statuses.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Check {
    pub name: Option<String>,
    pub context: Option<String>,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub state: Option<String>,
}

impl Check {
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .or(self.context.as_deref())
            .unwrap_or("check")
    }

    pub fn outcome(&self) -> &str {
        [&self.conclusion, &self.state, &self.status]
            .into_iter()
            .filter_map(|v| v.as_deref())
            .find(|v| !v.is_empty())
            .unwrap_or("PENDING")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChangedFile {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub body: String,
    pub url: String,
    pub author: Option<User>,
    pub labels: Vec<Label>,
    pub assignees: Vec<User>,
    pub comments: Vec<Comment>,
    pub reviews: Vec<Review>,
    pub is_draft: bool,
    pub is_cross_repository: bool,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    pub base_ref_name: String,
    pub updated_at: String,
    pub review_decision: Option<String>,
    pub mergeable: Option<String>,
    pub status_check_rollup: Option<Vec<Check>>,
    pub files: Vec<ChangedFile>,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Step {
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub number: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Job {
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub database_id: u64,
    pub steps: Vec<Step>,
    /// The fields below come from the REST API only.
    pub run_id: u64,
    pub started_at: Option<String>,
    /// Labels a runner must have to take the job.
    pub labels: Vec<String>,
    /// `None` until a runner has taken the job.
    pub runner_id: Option<u64>,
    pub runner_name: Option<String>,
    pub runner_group: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    pub database_id: u64,
    pub number: u64,
    pub display_title: String,
    pub workflow_name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub event: String,
    pub head_branch: String,
    pub head_sha: String,
    pub created_at: String,
    pub updated_at: String,
    pub url: String,
    pub jobs: Vec<Job>,
}

impl Run {
    pub fn is_active(&self) -> bool {
        self.status != "completed"
    }

    /// The conclusion once finished, otherwise the current status.
    pub fn outcome(&self) -> &str {
        match self.conclusion.as_deref() {
            Some(c) if !c.is_empty() => c,
            _ => &self.status,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub state: String,
}

impl Workflow {
    /// False for workflows GitHub generates itself and for ones whose file is gone.
    pub fn has_file(&self) -> bool {
        !self.path.is_empty() && !self.path.starts_with("dynamic/")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TreeEntry {
    pub path: String,
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sha: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Tree {
    pub tree: Vec<TreeEntry>,
    pub truncated: bool,
}

/// A text file as it exists on a branch.
#[derive(Debug, Clone)]
pub struct RemoteFile {
    pub path: String,
    pub sha: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct RepoInfo {
    pub default_branch: String,
}

/// Remaining and total requests of GitHub's two main rate limits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quota {
    pub core: (u64, u64),
    pub graphql: (u64, u64),
}
