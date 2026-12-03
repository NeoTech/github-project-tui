//! Thin, shell-free wrapper around the GitHub CLI.
//!
//! Every call spawns `gh` with an explicit argument vector. Free-form text (titles,
//! bodies, file contents) is sent as JSON on stdin so it needs no quoting on any OS.

mod accounts;
pub mod commit;
mod insights;
mod locate;
pub mod models;
pub mod throttle;

use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub use accounts::{RepoSummary, Scope};
pub use models::*;

const ISSUE_LIST: &str = "number,title,state,url,author,labels,assignees,createdAt,updatedAt";
const ISSUE_VIEW: &str =
    "number,title,state,body,url,author,labels,assignees,comments,createdAt,updatedAt";
const PR_LIST: &str = "headRefOid,number,title,state,url,author,labels,assignees,isDraft,isCrossRepository,headRefName,baseRefName,updatedAt,reviewDecision";
const PR_VIEW: &str = "headRefOid,number,title,state,body,url,author,labels,assignees,comments,reviews,isDraft,isCrossRepository,headRefName,baseRefName,updatedAt,reviewDecision,mergeable,statusCheckRollup,files,additions,deletions";
const RUN_LIST: &str = "databaseId,number,displayTitle,workflowName,status,conclusion,event,headBranch,headSha,createdAt,updatedAt,url";
const RUN_VIEW: &str = "databaseId,number,displayTitle,workflowName,status,conclusion,event,headBranch,headSha,createdAt,updatedAt,url,jobs";

/// Longest log kept in memory; older lines are dropped.
const MAX_LOG_LINES: usize = 5000;

#[derive(Debug, Clone)]
pub struct Gh {
    program: OsString,
    pub repo: String,
}

fn program() -> OsString {
    locate::find().unwrap_or_else(|| "gh".into())
}

fn exec(program: &OsString, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
    let _permit = throttle::LIMITER.acquire();
    exec_now(program, args, stdin)
}

/// Runs `gh` without waiting for the throttle.
fn exec_now(program: &OsString, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "cat")
        .env("NO_COLOR", "1")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("GH_FORCE_TTY")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow!(locate::install_help())
        } else {
            anyhow!("could not start gh: {e}")
        }
    })?;
    // Feed stdin from another thread so a large payload cannot deadlock against
    // a child that is already filling its output pipes.
    let writer = match (stdin, child.stdin.take()) {
        (Some(data), Some(mut pipe)) => {
            let data = data.to_vec();
            Some(std::thread::spawn(move || pipe.write_all(&data)))
        }
        _ => None,
    };
    let out = child.wait_with_output().context("waiting for gh")?;
    if let Some(w) = writer {
        let _ = w.join();
    }
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let mut message = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // `gh api` prints the response body, which explains validation errors, on stdout.
    if let Ok(body) = serde_json::from_slice::<Value>(&out.stdout)
        && let Some(errors) = body.get("errors")
    {
        message.push('\n');
        message.push_str(&errors.to_string());
    }
    if message.is_empty() {
        message = format!("gh exited with {}", out.status);
    }
    bail!(message)
}

fn parse<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).context("unexpected output from gh")
}

/// Fails, with installation instructions if there is no `gh`, unless it can be run.
pub fn require() -> Result<()> {
    exec(&program(), &["--version"], None).map(drop)
}

/// Percent-encodes a value for use in an API path, leaving `/` alone.
pub fn encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Like [`encode_path`], for a value that must stay a single path segment.
fn encode_segment(s: &str) -> String {
    encode_path(s).replace('/', "%2F")
}

pub fn valid_repo(s: &str) -> bool {
    let parts: Vec<&str> = s.split('/').collect();
    (2..=3).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty()
                && !p.starts_with('-')
                && *p != ".."
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        })
}

/// `gh ... create` prints the URL of what it made; the number is its last segment.
fn number_from_url(output: &str) -> u64 {
    output
        .split_whitespace()
        .last()
        .and_then(|url| url.rsplit('/').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

fn decode_text(b64: &str) -> Result<String> {
    let compact: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(compact)
        .context("invalid base64 from GitHub")?;
    if bytes.contains(&0) {
        bail!("this is a binary file and cannot be shown or edited");
    }
    String::from_utf8(bytes).map_err(|_| anyhow!("file is not valid UTF-8 and cannot be edited"))
}

impl Gh {
    #[cfg(test)]
    pub fn fake(program: &str) -> Gh {
        Gh {
            program: program.into(),
            repo: "octo/demo".into(),
        }
    }

    /// Resolves the repository: the given `owner/name`, or the one of the current directory.
    pub fn connect(repo: Option<&str>) -> Result<(Gh, RepoInfo)> {
        let program = program();
        let mut args = vec!["repo", "view"];
        if let Some(r) = repo {
            if !valid_repo(r) {
                bail!("`{r}` is not a repository name; use owner/name");
            }
            args.push(r);
        }
        args.extend(["--json", "nameWithOwner,defaultBranchRef,url"]);
        let v: Value = parse(&exec(&program, &args, None)?)?;
        let name = v["nameWithOwner"].as_str().unwrap_or_default().to_string();
        if name.is_empty() {
            bail!("gh did not report a repository name");
        }
        // Keep the host for GitHub Enterprise so later calls reach the same server.
        let host = v["url"]
            .as_str()
            .and_then(|u| u.split("://").nth(1))
            .and_then(|u| u.split('/').next())
            .unwrap_or("github.com");
        let full = if host == "github.com" {
            name.clone()
        } else {
            format!("{host}/{name}")
        };
        let default_branch = v["defaultBranchRef"]["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("main");
        Ok((
            Gh {
                program,
                repo: full,
            },
            RepoInfo {
                default_branch: default_branch.to_string(),
            },
        ))
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        exec(&self.program, args, None)
    }

    /// Runs a `gh` subcommand against the selected repository.
    fn repo_cmd(&self, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
        let mut all = args.to_vec();
        all.extend(["--repo", &self.repo]);
        exec(&self.program, &all, stdin)
    }

    fn host_and_path(&self) -> (Option<&str>, &str) {
        match self.repo.matches('/').count() {
            2 => {
                let (host, rest) = self.repo.split_once('/').unwrap_or(("", &self.repo));
                (Some(host), rest)
            }
            _ => (None, &self.repo),
        }
    }

    /// Calls the REST API below `repos/{owner}/{name}/`.
    pub fn api(&self, method: &str, path: &str, body: Option<&Value>) -> Result<String> {
        let (host, repo) = self.host_and_path();
        let endpoint = format!("repos/{repo}/{path}");
        let mut args = vec!["api", "--method", method, endpoint.as_str()];
        if let Some(h) = host {
            args.extend(["--hostname", h]);
        }
        let payload = body.map(|b| b.to_string());
        if payload.is_some() {
            args.extend(["--input", "-"]);
        }
        exec(&self.program, &args, payload.as_deref().map(str::as_bytes))
    }

    pub fn api_json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<T> {
        parse(&self.api(method, path, body)?)
    }

    /// Fetches every page of a list below `repos/{owner}/{name}/`.
    fn api_pages<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let (_, repo) = self.host_and_path();
        self.pages(&format!("repos/{repo}/{path}"))
    }

    /// Fetches every page of a list endpoint.
    fn pages<T: DeserializeOwned>(&self, endpoint: &str) -> Result<Vec<T>> {
        let (host, _) = self.host_and_path();
        let mut args = vec!["api", "--paginate", endpoint];
        if let Some(h) = host {
            args.extend(["--hostname", h]);
        }
        let text = self.run(&args)?;
        // Pages arrive as back-to-back JSON arrays.
        let mut all = Vec::new();
        for page in serde_json::Deserializer::from_str(&text).into_iter::<Vec<T>>() {
            all.extend(page.context("unexpected output from gh")?);
        }
        Ok(all)
    }

    /// Remaining API quota. GitHub does not count this request against it.
    pub fn quota(&self) -> Result<Quota> {
        let mut args = vec!["api", "rate_limit"];
        if let (Some(host), _) = self.host_and_path() {
            args.extend(["--hostname", host]);
        }
        let v: Value = parse(&exec_now(&self.program, &args, None)?)?;
        let of = |name: &str| {
            let r = &v["resources"][name];
            (
                r["remaining"].as_u64().unwrap_or(0),
                r["limit"].as_u64().unwrap_or(0),
            )
        };
        Ok(Quota {
            core: of("core"),
            graphql: of("graphql"),
        })
    }

    // ----- issues -----

    pub fn issues(&self, state: &str, limit: usize) -> Result<Vec<Issue>> {
        let limit = limit.to_string();
        parse(&self.repo_cmd(
            &[
                "issue", "list", "--state", state, "--limit", &limit, "--json", ISSUE_LIST,
            ],
            None,
        )?)
    }

    pub fn issue(&self, number: u64) -> Result<Issue> {
        let n = number.to_string();
        parse(&self.repo_cmd(&["issue", "view", &n, "--json", ISSUE_VIEW], None)?)
    }

    /// Runs a subcommand whose free-form text is read from stdin via `--body-file -`.
    fn with_body(&self, args: &[&str], body: &str) -> Result<String> {
        let mut all = args.to_vec();
        all.extend(["--body-file", "-"]);
        self.repo_cmd(&all, Some(body.as_bytes()))
    }

    pub fn create_issue(&self, title: &str, body: &str, labels: &[String]) -> Result<u64> {
        let title = format!("--title={title}");
        // `--label` splits on commas, so quote each name as a CSV field.
        let labels: Vec<String> = labels
            .iter()
            .map(|l| format!("--label=\"{}\"", l.replace('"', "\"\"")))
            .collect();
        let mut args = vec!["issue", "create", title.as_str()];
        args.extend(labels.iter().map(String::as_str));
        Ok(number_from_url(&self.with_body(&args, body)?))
    }

    /// Updates fields shared by issues and pull requests. This uses `gh api` because
    /// `gh issue edit` in older releases fails on GitHub's retired classic projects.
    pub fn patch_issue(&self, number: u64, fields: Value) -> Result<()> {
        self.api("PATCH", &format!("issues/{number}"), Some(&fields))
            .map(drop)
    }

    /// `kind` is `issue` or `pr`.
    pub fn comment(&self, kind: &str, number: u64, body: &str) -> Result<()> {
        let n = number.to_string();
        self.with_body(&[kind, "comment", &n], body).map(drop)
    }

    /// Closes or reopens an `issue` or `pr`.
    pub fn set_open(&self, kind: &str, number: u64, open: bool) -> Result<()> {
        let n = number.to_string();
        let verb = if open { "reopen" } else { "close" };
        self.repo_cmd(&[kind, verb, &n], None).map(drop)
    }

    pub fn delete_issue(&self, number: u64) -> Result<()> {
        let n = number.to_string();
        self.repo_cmd(&["issue", "delete", &n, "--yes"], None)
            .map(drop)
    }

    /// Adds and removes only what the user changed, leaving concurrent edits alone.
    pub fn change_labels(&self, number: u64, add: &[String], remove: &[String]) -> Result<()> {
        if !add.is_empty() {
            self.api(
                "POST",
                &format!("issues/{number}/labels"),
                Some(&json!({"labels": add})),
            )?;
        }
        for name in remove {
            let path = format!("issues/{number}/labels/{}", encode_segment(name));
            match self.api("DELETE", &path, None) {
                // Someone else removed it first.
                Err(e) if !e.to_string().contains("HTTP 404") => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn change_assignees(&self, number: u64, add: &[String], remove: &[String]) -> Result<()> {
        let path = format!("issues/{number}/assignees");
        if !add.is_empty() {
            self.api("POST", &path, Some(&json!({"assignees": add})))?;
        }
        if !remove.is_empty() {
            self.api("DELETE", &path, Some(&json!({"assignees": remove})))?;
        }
        Ok(())
    }

    pub fn assignable_users(&self) -> Result<Vec<User>> {
        self.api_pages("assignees?per_page=100")
    }

    // ----- pull requests -----

    pub fn pulls(&self, state: &str, limit: usize) -> Result<Vec<PullRequest>> {
        let limit = limit.to_string();
        parse(&self.repo_cmd(
            &[
                "pr", "list", "--state", state, "--limit", &limit, "--json", PR_LIST,
            ],
            None,
        )?)
    }

    pub fn pull(&self, number: u64) -> Result<PullRequest> {
        let n = number.to_string();
        parse(&self.repo_cmd(&["pr", "view", &n, "--json", PR_VIEW], None)?)
    }

    pub fn pull_diff(&self, number: u64) -> Result<String> {
        let n = number.to_string();
        self.repo_cmd(&["pr", "diff", &n], None)
    }

    pub fn create_pull(
        &self,
        title: &str,
        body: &str,
        head: &str,
        base: &str,
        draft: bool,
    ) -> Result<u64> {
        let title = format!("--title={title}");
        let head = format!("--head={head}");
        let base = format!("--base={base}");
        let mut args = vec!["pr", "create", title.as_str(), head.as_str(), base.as_str()];
        if draft {
            args.push("--draft");
        }
        Ok(number_from_url(&self.with_body(&args, body)?))
    }

    /// GitHub cannot delete pull requests; this closes one and removes its branch.
    pub fn discard_pull(&self, number: u64, branch: &str, open: bool) -> Result<()> {
        if !open {
            return self.delete_branch(branch);
        }
        let n = number.to_string();
        self.repo_cmd(&["pr", "close", &n, "--delete-branch"], None)
            .map(drop)
    }

    /// `method` is one of `merge`, `squash` or `rebase`. The merge is refused if the
    /// branch has moved past `head`, the commit the user was looking at.
    pub fn merge_pull(
        &self,
        number: u64,
        method: &str,
        delete_branch: bool,
        head: &str,
    ) -> Result<()> {
        let n = number.to_string();
        let flag = format!("--{method}");
        let mut args = vec!["pr", "merge", n.as_str(), flag.as_str()];
        args.extend(["--match-head-commit", head]);
        if delete_branch {
            args.push("--delete-branch");
        }
        self.repo_cmd(&args, None).map(drop)
    }

    pub fn set_ready(&self, number: u64, ready: bool) -> Result<()> {
        let n = number.to_string();
        let mut args = vec!["pr", "ready", n.as_str()];
        if !ready {
            args.push("--undo");
        }
        self.repo_cmd(&args, None).map(drop)
    }

    /// `kind` is one of `approve`, `request-changes` or `comment`.
    pub fn review(&self, number: u64, kind: &str, body: &str) -> Result<()> {
        let n = number.to_string();
        let flag = format!("--{kind}");
        let args = vec!["pr", "review", n.as_str(), flag.as_str()];
        if !body.trim().is_empty() {
            return self.with_body(&args, body).map(drop);
        }
        self.repo_cmd(&args, None).map(drop)
    }

    pub fn delete_branch(&self, branch: &str) -> Result<()> {
        self.api(
            "DELETE",
            &format!("git/refs/heads/{}", encode_path(branch)),
            None,
        )
        .map(drop)
    }

    /// Opens an issue or pull request page in the system browser.
    pub fn open_web(&self, kind: &str, id: u64) -> Result<()> {
        let id = id.to_string();
        self.repo_cmd(&[kind, "view", &id, "--web"], None).map(drop)
    }

    // ----- labels -----

    pub fn labels(&self) -> Result<Vec<Label>> {
        self.api_pages("labels?per_page=100")
    }

    pub fn create_label(&self, name: &str, color: &str, description: &str) -> Result<()> {
        let color = format!("--color={color}");
        let description = format!("--description={description}");
        self.run(&[
            "label",
            "create",
            &color,
            &description,
            "--repo",
            &self.repo,
            "--",
            name,
        ])
        .map(drop)
    }

    /// Edits and deletions go through `gh api`: `gh label` does not escape names such
    /// as `kind/bug` or `C#`, and cannot clear a description.
    pub fn update_label(
        &self,
        old: &str,
        name: &str,
        color: &str,
        description: &str,
    ) -> Result<()> {
        self.api(
            "PATCH",
            &format!("labels/{}", encode_segment(old)),
            Some(&json!({"new_name": name, "color": color, "description": description})),
        )
        .map(drop)
    }

    pub fn delete_label(&self, name: &str) -> Result<()> {
        self.api("DELETE", &format!("labels/{}", encode_segment(name)), None)
            .map(drop)
    }

    // ----- actions -----

    pub fn runs(&self, limit: usize, workflow: Option<u64>) -> Result<Vec<Run>> {
        let limit = limit.to_string();
        let id = workflow.map(|w| w.to_string());
        let mut args = vec!["run", "list", "--limit", limit.as_str(), "--json", RUN_LIST];
        if let Some(id) = &id {
            args.extend(["--workflow", id]);
        }
        parse(&self.repo_cmd(&args, None)?)
    }

    pub fn run_view(&self, id: u64) -> Result<Run> {
        let id = id.to_string();
        parse(&self.repo_cmd(&["run", "view", &id, "--json", RUN_VIEW], None)?)
    }

    pub fn run_log(&self, id: u64, failed_only: bool) -> Result<String> {
        let id = id.to_string();
        let flag = if failed_only { "--log-failed" } else { "--log" };
        let text = self.repo_cmd(&["run", "view", &id, flag], None)?;
        let total = text.lines().count();
        if total <= MAX_LOG_LINES {
            return Ok(text);
        }
        let skipped = total - MAX_LOG_LINES;
        let tail: Vec<&str> = text.lines().skip(skipped).collect();
        Ok(format!(
            "… {skipped} earlier lines not shown …\n{}",
            tail.join("\n")
        ))
    }

    pub fn cancel_run(&self, id: u64) -> Result<()> {
        let id = id.to_string();
        self.repo_cmd(&["run", "cancel", &id], None).map(drop)
    }

    pub fn rerun(&self, id: u64, failed_only: bool, debug: bool) -> Result<()> {
        let id = id.to_string();
        let mut args = vec!["run", "rerun", id.as_str()];
        if failed_only {
            args.push("--failed");
        }
        if debug {
            args.push("--debug");
        }
        self.repo_cmd(&args, None).map(drop)
    }

    pub fn delete_run(&self, id: u64) -> Result<()> {
        let id = id.to_string();
        self.repo_cmd(&["run", "delete", &id], None).map(drop)
    }

    pub fn workflows(&self) -> Result<Vec<Workflow>> {
        parse(&self.repo_cmd(
            &[
                "workflow",
                "list",
                "--all",
                "--limit",
                "100",
                "--json",
                "id,name,path,state",
            ],
            None,
        )?)
    }

    pub fn dispatch(&self, id: u64, git_ref: &str, inputs: &[(String, String)]) -> Result<()> {
        let id = id.to_string();
        let git_ref = format!("--ref={git_ref}");
        let map: serde_json::Map<String, Value> = inputs
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let payload = Value::Object(map).to_string();
        self.repo_cmd(
            &["workflow", "run", &id, &git_ref, "--json"],
            Some(payload.as_bytes()),
        )
        .map(drop)
    }

    pub fn set_workflow_enabled(&self, id: u64, enabled: bool) -> Result<()> {
        let id = id.to_string();
        let verb = if enabled { "enable" } else { "disable" };
        self.repo_cmd(&["workflow", verb, &id], None).map(drop)
    }

    // ----- repository contents -----

    pub fn branches(&self) -> Result<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct Branch {
            name: String,
        }
        Ok(self
            .api_pages::<Branch>("branches?per_page=100")?
            .into_iter()
            .map(|b| b.name)
            .collect())
    }

    pub fn tree(&self, git_ref: &str) -> Result<Tree> {
        let sha = self.branch_head(git_ref)?;
        self.api_json("GET", &format!("git/trees/{sha}?recursive=1"), None)
    }

    pub fn blob_text(&self, sha: &str) -> Result<String> {
        let v: Value = self.api_json("GET", &format!("git/blobs/{}", encode_path(sha)), None)?;
        decode_text(v["content"].as_str().unwrap_or_default())
    }

    /// Reads one file from a branch.
    pub fn file(&self, path: &str, git_ref: &str) -> Result<RemoteFile> {
        let query = encode_path(git_ref).replace('/', "%2F");
        let v: Value = self.api_json(
            "GET",
            &format!("contents/{}?ref={query}", encode_path(path)),
            None,
        )?;
        if v["type"].as_str() != Some("file") {
            bail!("{path} is not a regular file");
        }
        let sha = v["sha"].as_str().unwrap_or_default().to_string();
        // Files over 1 MB come back without inline content.
        let text = if v["encoding"].as_str() == Some("base64") {
            decode_text(v["content"].as_str().unwrap_or_default())?
        } else {
            self.blob_text(&sha)?
        };
        Ok(RemoteFile {
            path: path.to_string(),
            sha,
            text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_api_paths() {
        assert_eq!(encode_path("a b/c#d?.md"), "a%20b/c%23d%3F.md");
        assert_eq!(encode_path("å"), "%C3%A5");
    }

    #[test]
    fn validates_repository_names() {
        assert!(valid_repo("octo/hello-world"));
        assert!(valid_repo("ghe.example.com/octo/repo"));
        assert!(!valid_repo("--web/x"));
        assert!(!valid_repo("octo"));
        assert!(!valid_repo("a/../b"));
    }

    #[test]
    fn reads_numbers_from_urls() {
        assert_eq!(
            number_from_url("Creating...\nhttps://github.com/o/r/pull/42\n"),
            42
        );
    }

    #[test]
    fn refuses_binary_content() {
        assert_eq!(decode_text("aGVs\nbG8=").unwrap(), "hello");
        assert!(decode_text("AAEC").is_err());
    }
}
