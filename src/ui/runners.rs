//! Drawing the Runners section: its rows and the reading pane of a runner.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, Data, Detail, RUNNER_STATES};
use crate::gh::{Runner, RunnerJob};

use super::detail::{dim, field, heading, title};
use super::theme::{ago, clean};

type Lines = Vec<Line<'static>>;

fn mark(r: &Runner) -> Span<'static> {
    match r.activity() {
        "busy" => Span::styled("● ", Style::default().fg(Color::Yellow)),
        "idle" => Span::styled("● ", Style::default().fg(Color::Green)),
        _ => Span::styled("○ ", dim()),
    }
}

fn label_names(r: &Runner) -> String {
    let names: Vec<String> = r.labels.iter().map(|l| clean(&l.name)).collect();
    names.join(", ")
}

/// One row of the list: state, name, then what it is.
pub fn row(r: &Runner) -> Line<'static> {
    Line::from(vec![
        mark(r),
        Span::raw(clean(&r.name)),
        Span::styled(
            format!("  {} · {} · {}", r.activity(), clean(&r.os), label_names(r)),
            dim(),
        ),
    ])
}

/// What an empty list says, in place of the general text.
pub fn empty_text(app: &App) -> String {
    if app.runners.is_empty() {
        "No self-hosted runners. This list shows the repository's own self-hosted \
         runners; GitHub-hosted runners and runners of an organization are not listed."
            .into()
    } else {
        format!(
            "No {} runners among the {} loaded. f changes the state filter.",
            RUNNER_STATES[app.runner_state],
            app.runners.len()
        )
    }
}

fn job_lines(found: &RunnerJob) -> Lines {
    let (run, job) = (&found.run, &found.job);
    let step = match found.current_step() {
        Some(s) => clean(&s.name),
        None => "between steps".into(),
    };
    let started = job.started_at.as_deref().map(ago).unwrap_or_default();
    vec![
        field("Workflow", clean(&run.workflow_name)),
        field(
            "Run",
            format!("#{} {}", run.number, clean(&run.display_title)),
        ),
        field("Job", clean(&job.name)),
        field("Branch", clean(&run.head_branch)),
        field("Step", step),
        field("Started", started),
        Line::default(),
        Line::styled("v shows the run under Action Runs.", dim()),
    ]
}

/// The reading pane of the selected runner. `detail` is the search for its job,
/// which only a busy runner has.
pub fn detail(app: &App, detail: Option<&Detail>) -> Lines {
    let Some(r) = app.runner() else {
        return Vec::new();
    };
    let mut out = vec![
        title(&r.name),
        Line::from(vec![
            mark(r),
            Span::raw(format!("{} · {}", r.status, r.activity())),
        ]),
        field("OS", clean(&r.os)),
        field("Version", clean(&r.version)),
        field("Labels", label_names(r)),
        field("ID", r.id.to_string()),
        Line::default(),
        heading("Current job"),
    ];
    if !r.online() {
        out.push(Line::styled(
            "Offline: the runner is not connected to GitHub and runs no job.",
            dim(),
        ));
        return out;
    }
    if !r.busy {
        out.push(Line::styled("Idle: waiting for a job.", dim()));
        return out;
    }
    let Some(detail) = detail else {
        out.push(Line::styled("Looking for its job…", dim()));
        return out;
    };
    if let Some(e) = &detail.error {
        out.extend(
            crate::render::sanitize(e)
                .lines()
                .map(|l| Line::styled(l.to_string(), Style::default().fg(Color::Red))),
        );
        out.push(Line::styled("Press r to retry.", dim()));
    }
    match &detail.data {
        Some(Data::RunnerJob(Some(found))) => out.extend(job_lines(found)),
        Some(Data::RunnerJob(None)) => out.push(Line::styled(
            "Busy, but no job in progress in this repository names it. The job may \
             have just ended; r looks again.",
            dim(),
        )),
        _ if detail.error.is_none() => out.push(Line::styled("Looking for its job…", dim())),
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Key, Section};
    use crate::gh::{Job, Run, Step};

    fn text(lines: &Lines) -> String {
        let line = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        lines.iter().map(line).collect::<Vec<_>>().join("\n")
    }

    fn app(status: &str, busy: bool) -> App {
        let mut app = crate::tests::app();
        app.section = Section::Runners;
        app.runners = vec![Runner {
            id: 4,
            name: "builder".into(),
            status: status.into(),
            busy,
            ..Default::default()
        }];
        app
    }

    #[test]
    fn idle_and_offline_runners_say_so() {
        let idle = text(&detail(&app("online", false), None));
        assert!(idle.contains("Idle: waiting for a job."));
        let offline = text(&detail(&app("offline", true), None));
        assert!(offline.contains("Offline"));
    }

    #[test]
    fn a_busy_runner_shows_its_job() {
        let mut app = app("online", true);
        let found = RunnerJob {
            run: Run {
                number: 12,
                display_title: "Speed up start".into(),
                workflow_name: "CI".into(),
                head_branch: "faster".into(),
                ..Default::default()
            },
            job: Job {
                name: "test".into(),
                steps: vec![
                    Step {
                        name: "Check out".into(),
                        status: "completed".into(),
                        ..Default::default()
                    },
                    Step {
                        name: "Run tests".into(),
                        status: "in_progress".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        };
        let entry = app.details.entry(Key::RunnerJob(4)).or_default();
        entry.data = Some(Data::RunnerJob(Some(Box::new(found))));
        let shown = text(&detail(&app, app.details.get(&Key::RunnerJob(4))));
        for part in ["CI", "#12 Speed up start", "test", "faster", "Run tests"] {
            assert!(shown.contains(part), "{part} missing from\n{shown}");
        }
    }

    #[test]
    fn an_empty_list_names_what_is_not_listed() {
        let mut app = app("online", false);
        app.runner_state = 2;
        assert!(empty_text(&app).contains("No offline runners"));
        app.runners.clear();
        assert!(empty_text(&app).contains("GitHub-hosted runners"));
    }
}
