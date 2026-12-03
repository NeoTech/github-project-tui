//! Commits a set of file changes on a new branch and opens a pull request,
//! entirely through the API. The local working copy is never touched.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::{Gh, encode_path};

#[derive(Debug, Clone)]
pub struct Change {
    /// New content, or `None` to delete the file.
    pub content: Option<String>,
    /// Blob the edit started from; `None` for a new file.
    pub original_sha: Option<String>,
    pub mode: String,
}

#[derive(Debug, Clone)]
pub struct Proposal {
    pub base: String,
    pub branch: String,
    pub message: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub changes: Vec<(String, Change)>,
}

fn is_not_found(e: &anyhow::Error) -> bool {
    e.to_string().contains("HTTP 404")
}

fn sha_of(v: &Value, what: &str) -> Result<String> {
    v.as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("GitHub returned no sha for {what}"))
}

impl Gh {
    pub fn branch_head(&self, branch: &str) -> Result<String> {
        let v: Value = self.api_json(
            "GET",
            &format!("git/ref/heads/{}", encode_path(branch)),
            None,
        )?;
        sha_of(&v["object"]["sha"], branch)
    }

    fn blob_sha_at(&self, path: &str, commit: &str) -> Result<Option<String>> {
        match self.api_json::<Value>(
            "GET",
            &format!("contents/{}?ref={commit}", encode_path(path)),
            None,
        ) {
            Ok(v) => Ok(v["sha"].as_str().map(str::to_string)),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Returns the number of the new pull request.
    pub fn propose(&self, p: &Proposal) -> Result<u64> {
        if p.changes.is_empty() {
            bail!("there are no changes to commit");
        }
        if p.branch == p.base {
            bail!("the new branch must differ from the base branch");
        }
        let head = self.branch_head(&p.base)?;

        // Refuse to silently overwrite work that landed after the file was opened.
        for (path, change) in &p.changes {
            let current = self.blob_sha_at(path, &head)?;
            if current != change.original_sha {
                bail!(
                    "{path} changed on {} since you opened it. Discard the staged change and edit the current version.",
                    p.base
                );
            }
        }

        let commit: Value = self.api_json("GET", &format!("git/commits/{head}"), None)?;
        let base_tree = sha_of(&commit["tree"]["sha"], "base tree")?;
        let entries: Vec<Value> = p
            .changes
            .iter()
            .map(|(path, c)| match &c.content {
                Some(text) => {
                    json!({"path": path, "mode": c.mode, "type": "blob", "content": text})
                }
                None => json!({"path": path, "mode": c.mode, "type": "blob", "sha": null}),
            })
            .collect();
        let tree: Value = self.api_json(
            "POST",
            "git/trees",
            Some(&json!({"base_tree": base_tree, "tree": entries})),
        )?;
        let tree = sha_of(&tree["sha"], "new tree")?;
        let new_commit: Value = self.api_json(
            "POST",
            "git/commits",
            Some(&json!({"message": p.message, "tree": tree, "parents": [head]})),
        )?;
        let new_commit = sha_of(&new_commit["sha"], "new commit")?;
        // Creating the ref fails if the branch exists, so nothing is ever force-updated.
        self.api(
            "POST",
            "git/refs",
            Some(&json!({"ref": format!("refs/heads/{}", p.branch), "sha": new_commit})),
        )
        .with_context(|| format!("could not create branch {}", p.branch))?;

        match self.create_pull(&p.title, &p.body, &p.branch, &p.base, p.draft) {
            Ok(n) => Ok(n),
            Err(e) => {
                // Remove the branch we just made so that retrying works.
                let note = match self.delete_branch(&p.branch) {
                    Ok(()) => String::new(),
                    Err(_) => format!(" (branch {} was left behind)", p.branch),
                };
                Err(e.context(format!("could not open the pull request{note}")))
            }
        }
    }
}
