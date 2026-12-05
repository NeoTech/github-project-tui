//! Self-hosted runners of a repository, the jobs of a run as the REST API gives
//! them (with the runner of each job), and the search for a runner's current job.

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use super::pages::{Keyed, PAGE, Page, first_pages, numbered, page_number, run_of};
use super::{Gh, Job, Run, Step};

/// Most pages of jobs read for one run.
const JOB_PAGES: usize = 3;
/// Most runs in progress whose jobs are read when looking for a runner's job.
pub const RUNS_SEARCHED: usize = 20;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RunnerLabel {
    pub name: String,
    /// `read-only` for the labels GitHub gives, `custom` for added ones.
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Runner {
    pub id: u64,
    pub name: String,
    pub os: String,
    /// `online` or `offline`.
    pub status: String,
    pub busy: bool,
    pub labels: Vec<RunnerLabel>,
    pub version: String,
}

impl Runner {
    pub fn online(&self) -> bool {
        self.status == "online"
    }

    /// Working on a job right now; an offline runner never is.
    pub fn working(&self) -> bool {
        self.busy && self.online()
    }

    /// `busy`, `idle` or `offline`.
    pub fn activity(&self) -> &'static str {
        match (self.online(), self.busy) {
            (false, _) => "offline",
            (true, true) => "busy",
            (true, false) => "idle",
        }
    }
}

impl Keyed for Runner {
    fn key(&self) -> u64 {
        self.id
    }
}

impl Keyed for Job {
    fn key(&self) -> u64 {
        self.database_id
    }
}

/// A job as `GET actions/runs/{id}/jobs` describes it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RestJob {
    id: u64,
    run_id: u64,
    name: String,
    status: String,
    conclusion: Option<String>,
    started_at: Option<String>,
    steps: Vec<Step>,
    labels: Vec<String>,
    runner_id: Option<u64>,
    runner_name: Option<String>,
    runner_group_name: Option<String>,
}

impl From<RestJob> for Job {
    fn from(j: RestJob) -> Job {
        let text = |s: Option<String>| s.filter(|s| !s.is_empty());
        Job {
            database_id: j.id,
            run_id: j.run_id,
            name: j.name,
            status: j.status,
            conclusion: j.conclusion,
            started_at: j.started_at,
            steps: j.steps,
            labels: j.labels,
            // GitHub sends 0 or null before a runner has taken the job.
            runner_id: j.runner_id.filter(|&id| id != 0),
            runner_name: text(j.runner_name),
            runner_group: text(j.runner_group_name),
        }
    }
}

/// The job a runner is working on, and the run it belongs to.
#[derive(Debug, Clone)]
pub struct RunnerJob {
    pub run: Run,
    pub job: Job,
}

impl RunnerJob {
    /// The step that is running, if one is.
    pub fn current_step(&self) -> Option<&Step> {
        self.job.steps.iter().find(|s| s.status == "in_progress")
    }
}

/// Reads a page of jobs.
fn jobs_of(mut reply: Value, number: usize) -> Result<Page<Job>> {
    let (items, next) = numbered(&mut reply, "jobs", number)?;
    let items = items
        .into_iter()
        .map(|v| serde_json::from_value::<RestJob>(v).map(Job::from))
        .collect::<Result<_, _>>()
        .context("unexpected reply from GitHub")?;
    Ok(Page { items, next })
}

/// Explains a refusal of the runner list, which needs more than read access.
pub fn explain_refusal(error: anyhow::Error) -> anyhow::Error {
    let text = format!("{error:#}");
    let refused = text.contains("HTTP 403") || text.contains("HTTP 404");
    if refused && !text.to_lowercase().contains("rate limit") {
        anyhow::anyhow!(
            "Listing runners needs admin access to the repository, or a token with \
             the runners permission. The other sections still work.\n\nGitHub said: {text}"
        )
    } else {
        error
    }
}

/// Looks through the jobs of `runs` for the one that runner `runner_id` is working
/// on. Stops at the first match, and reads the jobs of at most `RUNS_SEARCHED` runs.
pub fn find_job(
    runner_id: u64,
    runs: Vec<Run>,
    mut jobs: impl FnMut(u64) -> Result<Vec<Job>>,
) -> Result<Option<RunnerJob>> {
    for run in runs.into_iter().take(RUNS_SEARCHED) {
        let found = jobs(run.database_id)?
            .into_iter()
            .find(|j| j.runner_id == Some(runner_id) && j.status == "in_progress");
        if let Some(job) = found {
            return Ok(Some(RunnerJob { run, job }));
        }
    }
    Ok(None)
}

impl Gh {
    /// The repository's own self-hosted runners, by name.
    pub fn runners_page(&self, after: Option<&str>) -> Result<Page<Runner>> {
        let number = page_number(after);
        let path = format!("actions/runners?per_page={PAGE}&page={number}");
        let mut reply: Value = self.api_json("GET", &path, None).map_err(explain_refusal)?;
        let (items, next) = numbered(&mut reply, "runners", number)?;
        Ok(Page {
            items: items
                .into_iter()
                .map(|v| serde_json::from_value(v).context("unexpected reply from GitHub"))
                .collect::<Result<_>>()?,
            next,
        })
    }

    /// The jobs of the latest attempt of a run, with their runners.
    pub fn run_jobs(&self, run: u64) -> Result<Vec<Job>> {
        let (all, _) = first_pages(JOB_PAGES, |after| {
            let number = page_number(after);
            let path = format!("actions/runs/{run}/jobs?per_page={PAGE}&page={number}");
            jobs_of(self.api_json("GET", &path, None)?, number)
        })?;
        Ok(all.items)
    }

    /// The job runner `runner_id` is working on. Reads the runs in progress, then
    /// their jobs one run at a time until the runner is found.
    pub fn runner_job(&self, runner_id: u64) -> Result<Option<RunnerJob>> {
        let path = format!("actions/runs?status=in_progress&per_page={RUNS_SEARCHED}");
        let mut reply: Value = self.api_json("GET", &path, None)?;
        let (runs, _) = numbered(&mut reply, "workflow_runs", 1)?;
        let list = runs.iter().map(|v| run_of(v, &HashMap::new())).collect();
        let Some(mut found) = find_job(runner_id, list, |id| self.run_jobs(id))? else {
            return Ok(None);
        };
        // A run's own name may be a custom `run-name`; name its workflow instead,
        // which costs a call, so only once the job is found.
        let id = found.run.database_id;
        if let Some(v) = runs.iter().find(|v| v["id"].as_u64() == Some(id)) {
            found.run = run_of(v, &self.workflow_names());
        }
        Ok(Some(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn job(id: u64, runner: Option<u64>, status: &str) -> Job {
        Job {
            database_id: id,
            runner_id: runner,
            status: status.into(),
            ..Default::default()
        }
    }

    fn run(id: u64) -> Run {
        Run {
            database_id: id,
            ..Default::default()
        }
    }

    #[test]
    fn reads_runners() {
        let mut reply = json!({"total_count": 1, "runners": [{
            "id": 5, "name": "builder", "os": "Linux", "status": "online", "busy": true,
            "version": "2.300.0",
            "labels": [{"id": 0, "name": "self-hosted", "type": "read-only"},
                       {"id": 1, "name": "gpu", "type": "custom"}],
        }]});
        let (items, next) = numbered(&mut reply, "runners", 1).unwrap();
        let r: Runner = serde_json::from_value(items[0].clone()).unwrap();
        assert_eq!(next, None);
        assert_eq!(
            (r.id, r.activity(), r.labels[1].kind.as_str()),
            (5, "busy", "custom")
        );
        let offline = Runner {
            busy: true,
            status: "offline".into(),
            ..r
        };
        assert_eq!(offline.activity(), "offline");
        assert!(!offline.working());
    }

    #[test]
    fn reads_jobs_with_and_without_a_runner() {
        let reply = json!({"total_count": 2, "jobs": [
            {"id": 1, "run_id": 9, "name": "build", "status": "in_progress",
             "runner_id": 5, "runner_name": "builder", "runner_group_id": 1,
             "runner_group_name": "Default", "labels": ["self-hosted"],
             "steps": [{"name": "Set up job", "status": "completed",
                        "conclusion": "success", "number": 1}]},
            {"id": 2, "run_id": 9, "name": "deploy", "status": "queued",
             "runner_id": null, "runner_name": null, "runner_group_id": null,
             "runner_group_name": null, "labels": ["self-hosted", "gpu"], "steps": []},
        ]});
        let page = jobs_of(reply, 1).unwrap();
        let (a, b) = (&page.items[0], &page.items[1]);
        assert_eq!(a.runner_name.as_deref(), Some("builder"));
        assert_eq!(a.runner_group.as_deref(), Some("Default"));
        assert_eq!(a.steps.len(), 1);
        assert_eq!((b.runner_id, b.runner_name.as_deref()), (None, None));
        assert_eq!(b.labels, ["self-hosted", "gpu"]);
    }

    #[test]
    fn finds_the_job_of_a_busy_runner_and_stops_there() {
        let mut asked = Vec::new();
        let found = find_job(5, vec![run(30), run(20), run(10)], |id| {
            asked.push(id);
            Ok(match id {
                30 => vec![job(1, Some(6), "in_progress"), job(2, None, "queued")],
                // A job this runner finished earlier in the same run does not count.
                20 => vec![job(3, Some(5), "completed"), job(4, Some(5), "in_progress")],
                _ => panic!("read past the match"),
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!((found.run.database_id, found.job.database_id), (20, 4));
        assert_eq!(asked, [30, 20]);
    }

    #[test]
    fn the_search_is_bounded() {
        let mut calls = 0;
        let runs = (0..100).map(run).collect();
        let found = find_job(5, runs, |_| {
            calls += 1;
            Ok(vec![])
        })
        .unwrap();
        assert!(found.is_none());
        assert_eq!(calls, RUNS_SEARCHED);
    }

    #[test]
    fn no_access_is_explained() {
        let refused = explain_refusal(anyhow::anyhow!("gh: Must have admin rights (HTTP 403)"));
        assert!(format!("{refused:#}").contains("needs admin access"));
        let limited = explain_refusal(anyhow::anyhow!("API rate limit exceeded (HTTP 403)"));
        assert!(!format!("{limited:#}").contains("admin"));
        let other = explain_refusal(anyhow::anyhow!("could not connect"));
        assert_eq!(format!("{other:#}"), "could not connect");
    }
}
