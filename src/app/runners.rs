//! The Runners section: the repository's self-hosted runners, filtered by state,
//! and the way from a busy runner's job to its run.

use crate::gh::{Run, Runner};

use super::commands::Cmd;
use super::{App, Data, Key, Pinned, Section, Tone};

/// The state filter of the runner list, cycled with `f`.
pub const RUNNER_STATES: &[&str] = &["all", "online", "offline"];

/// What the `/` filter searches in.
pub fn row_text(r: &Runner) -> String {
    let labels: Vec<&str> = r.labels.iter().map(|l| l.name.as_str()).collect();
    format!(
        "{} {} {} {} {}",
        r.name,
        r.status,
        r.activity(),
        r.os,
        labels.join(" ")
    )
}

impl App {
    /// Whether runner `i` passes the state filter.
    pub(super) fn runner_shown(&self, i: usize) -> bool {
        match RUNNER_STATES[self.runner_state] {
            "online" => self.runners[i].online(),
            "offline" => !self.runners[i].online(),
            _ => true,
        }
    }

    /// The runners are filtered as loaded, so the next state needs no new call.
    pub(super) fn cycle_runner_state(&mut self) {
        let keep = self.selected_id(Section::Runners);
        self.runner_state = (self.runner_state + 1) % RUNNER_STATES.len();
        self.panes[Section::Runners.index()].offset = 0;
        self.reselect(Section::Runners, keep);
    }

    /// The job of the selected runner, once it has been found. A job found before
    /// a refresh showed the runner idle or offline no longer counts.
    pub fn runner_job(&self) -> Option<&crate::gh::RunnerJob> {
        let runner = self.runner().filter(|r| r.working())?;
        match &self.details.get(&Key::RunnerJob(runner.id))?.data {
            Some(Data::RunnerJob(Some(found))) => Some(found),
            _ => None,
        }
    }

    pub(super) fn runner_commands(&self, list: &mut Vec<(char, &'static str, Cmd)>) {
        if self.runner_job().is_some() {
            list.push(('v', "Go to the run of its job", Cmd::GoToRun));
        }
        self.runner_label_commands(list);
        list.extend([
            ('f', "Cycle state filter", Cmd::StateFilter),
            ('M', "Load more", Cmd::LoadMore),
        ]);
    }

    /// Shows the run of the selected runner's job under Action Runs.
    pub(super) fn go_to_run(&mut self) {
        let Some(found) = self.runner_job() else {
            self.say(Tone::Info, "This runner has no job to go to");
            return;
        };
        let run = Run {
            jobs: Vec::new(),
            ..found.run.clone()
        };
        self.open_pinned(Pinned::Run(run));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Focus;
    use crate::gh::{Job, RunnerJob, Step};
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn runner(id: u64, status: &str, busy: bool) -> Runner {
        Runner {
            id,
            name: format!("runner-{id}"),
            os: "Linux".into(),
            status: status.into(),
            busy,
            ..Default::default()
        }
    }

    /// An app in the Runners section with one busy, one idle and one offline runner.
    fn app() -> App {
        let mut app = crate::tests::app();
        app.runners = vec![
            runner(1, "online", true),
            runner(2, "online", false),
            runner(3, "offline", false),
        ];
        app.section = Section::Runners;
        app.panes[Section::Runners.index()].loaded = true;
        app
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn shown(app: &App) -> Vec<u64> {
        let visible = app.visible(Section::Runners);
        visible.iter().map(|&i| app.runners[i].id).collect()
    }

    fn found(app: &mut App, id: u64) {
        let job = RunnerJob {
            run: Run {
                database_id: 77,
                display_title: "Fix the build".into(),
                status: "in_progress".into(),
                ..Default::default()
            },
            job: Job {
                name: "test".into(),
                status: "in_progress".into(),
                runner_id: Some(id),
                steps: vec![Step {
                    name: "Run tests".into(),
                    status: "in_progress".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        };
        let detail = app.details.entry(Key::RunnerJob(id)).or_default();
        detail.data = Some(Data::RunnerJob(Some(Box::new(job))));
    }

    #[test]
    fn the_state_filter_cycles_without_calling_github() {
        let mut app = app();
        assert_eq!(shown(&app), [1, 2, 3]);
        press(&mut app, KeyCode::Char('f'));
        assert_eq!(shown(&app), [1, 2]);
        press(&mut app, KeyCode::Char('f'));
        assert_eq!(shown(&app), [3]);
        press(&mut app, KeyCode::Char('f'));
        assert_eq!(shown(&app), [1, 2, 3]);
        assert_eq!(app.busy, 0);
        // The other lists keep their own filters.
        assert_eq!((app.issue_state, app.pull_state), (0, 0));
    }

    #[test]
    fn the_text_filter_and_the_state_filter_combine() {
        let mut app = app();
        app.runners[1].labels = vec![crate::gh::runners::RunnerLabel {
            name: "gpu".into(),
            kind: "custom".into(),
        }];
        app.panes[Section::Runners.index()].filter = "idle".into();
        assert_eq!(shown(&app), [2]);
        app.panes[Section::Runners.index()].filter = "gpu".into();
        assert_eq!(shown(&app), [2]);
        app.runner_state = 2;
        assert!(shown(&app).is_empty());
    }

    #[test]
    fn a_busy_runner_asks_for_its_job_and_leads_to_its_run() {
        let mut app = app();
        assert_eq!(app.current_key(), Some(Key::RunnerJob(1)));
        assert!(!app.commands().iter().any(|c| c.2 == Cmd::GoToRun));
        found(&mut app, 1);
        assert_eq!(app.runner_job().unwrap().job.name, "test");
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(app.section, Section::Runs);
        assert_eq!(app.focus, Focus::Detail);
        assert_eq!(app.run().map(|r| r.database_id), Some(77));
        assert_eq!(app.current_key(), Some(Key::Run(77)));
    }

    #[test]
    fn a_job_found_before_the_runner_went_idle_is_not_offered() {
        let mut app = app();
        found(&mut app, 1);
        // A refresh shows the runner idle; the job found earlier stays cached.
        app.runners[0].busy = false;
        assert!(app.runner_job().is_none());
        assert!(!app.commands().iter().any(|c| c.2 == Cmd::GoToRun));
        press(&mut app, KeyCode::Char('v'));
        assert_eq!(app.section, Section::Runners);
    }

    #[test]
    fn an_idle_or_offline_runner_needs_no_call() {
        let mut app = app();
        press(&mut app, KeyCode::Down);
        assert_eq!(app.runner().map(|r| r.id), Some(2));
        assert_eq!(app.current_key(), None);
        press(&mut app, KeyCode::Down);
        assert_eq!(app.current_key(), None);
        // A runner that went offline in the middle of a job is not searched for.
        app.runners[2].busy = true;
        assert_eq!(app.current_key(), None);
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn the_job_search_waits_while_automatic_refreshing_is_paused() {
        let mut app = app();
        app.note_failure("HTTP 403: API rate limit exceeded");
        app.fetch_detail(Key::RunnerJob(1));
        assert_eq!(app.busy, 0);
        let detail = &app.details[&Key::RunnerJob(1)];
        assert!(detail.error.as_deref().unwrap().contains("rate limit"));
        assert!(!detail.loading);
    }

    #[test]
    fn a_refused_list_leaves_the_other_sections_usable() {
        let mut app = app();
        app.runners.clear();
        app.panes[Section::Runners.index()].error =
            Some("Listing runners needs admin access to the repository".into());
        press(&mut app, KeyCode::Char('1'));
        assert_eq!(app.section, Section::Issues);
        assert!(app.pane().error.is_none());
    }
}
