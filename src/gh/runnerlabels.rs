//! Reading and writing the labels of a repository's self-hosted runners.
//!
//! Every write is one call below `actions/runners/{id}/labels`; nothing here
//! retries. The writes sit behind [`LabelWriter`] so that tests use a fake.

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::runners::RunnerLabel;
use super::{Gh, encode_segment};

/// The calls that change a runner's labels.
pub trait LabelWriter {
    /// Adds custom labels; GitHub keeps the ones the runner has.
    fn add(&self, runner: u64, names: &[String]) -> Result<()>;
    /// Removes one custom label.
    fn remove(&self, runner: u64, name: &str) -> Result<()>;
    /// Removes every custom label; the read-only ones stay.
    fn clear(&self, runner: u64) -> Result<()>;
}

fn labels_path(runner: u64) -> String {
    format!("actions/runners/{runner}/labels")
}

fn label_path(runner: u64, name: &str) -> String {
    format!("{}/{}", labels_path(runner), encode_segment(name))
}

#[derive(Deserialize)]
struct Reply {
    labels: Vec<RunnerLabel>,
}

/// Whether `error` says that the token may not change runners, as opposed to a
/// rate limit, which GitHub also reports with 403.
pub fn refused(error: &str) -> bool {
    error.contains("HTTP 403") && !error.to_lowercase().contains("rate limit")
}

/// Explains a refused write; other errors are kept as they are.
pub fn explain_write_refusal(error: &str) -> String {
    if refused(error) {
        format!(
            "Changing runner labels needs admin access to the repository, or a token \
             that may write runners. The runners can still be read.\n\nGitHub said: {error}"
        )
    } else {
        error.to_string()
    }
}

impl Gh {
    /// The labels runner `runner` has now.
    pub fn runner_labels(&self, runner: u64) -> Result<Vec<RunnerLabel>> {
        let reply: Value = self.api_json("GET", &labels_path(runner), None)?;
        let reply: Reply = serde_json::from_value(reply).context("unexpected reply from GitHub")?;
        Ok(reply.labels)
    }
}

impl LabelWriter for Gh {
    fn add(&self, runner: u64, names: &[String]) -> Result<()> {
        let body = json!({ "labels": names });
        self.api("POST", &labels_path(runner), Some(&body))
            .map(drop)
    }

    fn remove(&self, runner: u64, name: &str) -> Result<()> {
        // `labels/`, `labels/.` or `labels/..` could reach another endpoint
        // (all labels, or the runner itself) once the path is normalised.
        if name.trim_matches('.').is_empty() {
            anyhow::bail!("the label name {name:?} cannot be removed on its own");
        }
        self.api("DELETE", &label_path(runner, name), None)
            .map(drop)
    }

    fn clear(&self, runner: u64) -> Result<()> {
        self.api("DELETE", &labels_path(runner), None).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_names_are_one_path_segment() {
        assert_eq!(labels_path(7), "actions/runners/7/labels");
        assert_eq!(label_path(7, "gpu"), "actions/runners/7/labels/gpu");
        assert_eq!(label_path(7, "a b/c"), "actions/runners/7/labels/a%20b%2Fc");
    }

    #[test]
    fn reads_the_labels_reply() {
        let reply = serde_json::json!({
            "total_count": 2,
            "labels": [
                {"id": 1, "name": "self-hosted", "type": "read-only"},
                {"id": 5, "name": "gpu", "type": "custom"}
            ]
        });
        let r: Reply = serde_json::from_value(reply).unwrap();
        assert_eq!(r.labels.len(), 2);
        assert_eq!(r.labels[0].kind, "read-only");
        assert_eq!(r.labels[1].name, "gpu");
    }

    #[test]
    fn only_a_refusal_is_explained() {
        let no = "HTTP 403: Resource not accessible by integration";
        assert!(refused(no));
        assert!(explain_write_refusal(no).contains("needs admin access"));
        let limit = "HTTP 403: API rate limit exceeded";
        assert!(!refused(limit));
        assert_eq!(explain_write_refusal(limit), limit);
        assert!(!refused("HTTP 422: Validation Failed"));
    }
}
