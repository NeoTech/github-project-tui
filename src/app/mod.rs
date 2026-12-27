//! Application state and background loading.

mod autolabel;
pub mod commands;
pub mod files;
pub mod input;
mod labelsetup;
mod paging;
mod preferences;
pub mod roadmap;
mod runnerlabels;
mod runners;
mod statistics;
mod switcher;
mod token;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::gh::commit::Change;
use crate::gh::pages::{Page, first_pages};
use crate::gh::*;
use crate::modal::{Modal, ModalKind};
use crate::settings::Settings;
use files::FileRow;
pub use runners::RUNNER_STATES;
pub use statistics::{Pinned, StatsPage, StatsState, Target};
pub use token::TokenDialog;

pub const ISSUE_STATES: &[&str] = &["open", "closed", "all"];
pub const PULL_STATES: &[&str] = &["open", "closed", "merged", "all"];
/// How long the selection must rest before its details are fetched.
const SETTLE: Duration = Duration::from_millis(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Issues,
    Pulls,
    Runs,
    Workflows,
    Files,
    Labels,
    Runners,
    Roadmap,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Section::Issues,
        Section::Pulls,
        Section::Runs,
        Section::Workflows,
        Section::Files,
        Section::Labels,
        Section::Runners,
        Section::Roadmap,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Issues => "Issues",
            Section::Pulls => "Pull Requests",
            Section::Runs => "Action Runs",
            Section::Workflows => "Workflows",
            Section::Files => "Files",
            Section::Labels => "Labels",
            Section::Runners => "Runners",
            Section::Roadmap => "Roadmap",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Nav,
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogView {
    Jobs,
    Failed,
    Full,
}

#[derive(Debug, Default)]
pub struct Pane {
    /// Position within the filtered rows.
    pub selected: usize,
    /// First row on screen, kept between frames.
    pub offset: usize,
    pub filter: String,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub paging: paging::Paging,
    generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Issue(u64),
    Pull(u64),
    Diff(u64),
    Run(u64),
    Log(u64, bool),
    Workflow(String),
    Blob {
        path: String,
        sha: String,
    },
    /// The job a busy runner is working on.
    RunnerJob(u64),
    /// An issue listed in the roadmap, of the roadmap's repository.
    RoadmapIssue(u64),
    RoadmapPull(u64),
}

pub enum Data {
    Issue(Box<Issue>),
    Pull(Box<PullRequest>),
    Run(Box<Run>),
    /// `None` when no job in progress names the runner.
    RunnerJob(Option<Box<RunnerJob>>),
    Text(String),
}

#[derive(Default)]
pub struct Detail {
    pub data: Option<Data>,
    pub error: Option<String>,
    pub loading: bool,
    stale: bool,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Good,
    Bad,
}

/// Screen regions from the last frame, used for mouse input.
#[derive(Default, Clone, Copy)]
pub struct Regions {
    pub nav: Rect,
    pub list: Rect,
    pub detail: Rect,
    /// The Workspace and Statistics names in the top bar.
    pub modes: [Rect; 2],
}

type Message = (u64, Box<dyn FnOnce(&mut App) + Send>);

pub struct App {
    pub gh: Gh,
    pub repo: RepoInfo,
    pub section: Section,
    pub focus: Focus,
    pub panes: [Pane; 8],

    pub issues: Vec<Issue>,
    pub pulls: Vec<PullRequest>,
    pub runs: Vec<Run>,
    pub workflows: Vec<Workflow>,
    pub labels: Vec<Label>,
    pub runners: Vec<Runner>,
    pub roadmap: roadmap::RoadmapView,

    pub issue_state: usize,
    pub pull_state: usize,
    /// Index into `RUNNER_STATES`; applied to the loaded runners.
    pub runner_state: usize,
    /// Marked runners and whether their labels may be changed.
    pub runner_labels: runnerlabels::LabelState,
    pub run_filter: Option<(u64, String)>,
    pub pull_diff: bool,
    pub log_view: LogView,

    pub stats: StatsState,
    pub settings: Settings,
    /// Where settings are saved; `None` keeps them for this session only.
    pub config_path: Option<PathBuf>,
    pub quota: Option<Quota>,
    quota_asked: Option<Instant>,
    /// No automatic refreshing before this time.
    backed_off: Option<Instant>,
    /// A pass of automatic pull request labelling is running.
    pub labelling: bool,
    /// Labels that could not be added, by pull request; not tried again.
    pub label_failures: HashSet<(u64, String)>,
    /// Board labels to offer to create, once no dialog is in the way.
    label_offer: Option<labelsetup::Missing>,
    /// Repositories whose labels were looked at this session.
    labels_seen: HashSet<String>,
    /// Item opened from the statistics window, kept in its list.
    pub pinned: Option<Pinned>,

    pub files_ref: String,
    pub tree: Tree,
    pub expanded: HashSet<String>,
    pub file_rows: Vec<FileRow>,
    /// Edits waiting to be committed to a new branch off `files_ref`.
    pub staged: BTreeMap<String, Change>,

    pub details: HashMap<Key, Detail>,
    pub detail_scroll: usize,
    /// Wrapped lines of the reading pane, rebuilt when invalidated.
    pub rendered: Option<(u16, Vec<Line<'static>>)>,
    shown: Option<(Section, Option<String>, Option<Key>)>,
    shown_since: Instant,

    pub modals: Vec<Modal>,
    next_modal: u64,
    pub status: Option<(String, Tone, Instant)>,
    pub filtering: bool,
    pub busy: usize,
    pub regions: Regions,
    pub quit: bool,
    /// Text to put on the clipboard once the key has been handled.
    pub clipboard: Option<crate::gh::token::Secret>,

    tx: Sender<Message>,
    rx: Receiver<Message>,
    /// Bumped when the repository changes so that late replies are dropped.
    epoch: u64,
    last_poll: Instant,
}

impl App {
    pub fn new(gh: Gh, repo: RepoInfo) -> Self {
        let (tx, rx) = channel();
        let files_ref = repo.default_branch.clone();
        App {
            gh,
            repo,
            section: Section::Issues,
            focus: Focus::List,
            panes: Default::default(),
            issues: Vec::new(),
            pulls: Vec::new(),
            runs: Vec::new(),
            workflows: Vec::new(),
            labels: Vec::new(),
            runners: Vec::new(),
            roadmap: Default::default(),
            issue_state: 0,
            pull_state: 0,
            runner_state: 0,
            runner_labels: Default::default(),
            run_filter: None,
            pull_diff: false,
            log_view: LogView::Jobs,
            stats: StatsState::default(),
            settings: Settings::default(),
            config_path: None,
            quota: None,
            quota_asked: None,
            backed_off: None,
            labelling: false,
            label_failures: HashSet::new(),
            label_offer: None,
            labels_seen: HashSet::new(),
            pinned: None,
            files_ref,
            tree: Tree::default(),
            expanded: HashSet::new(),
            file_rows: Vec::new(),
            staged: BTreeMap::new(),
            details: HashMap::new(),
            detail_scroll: 0,
            rendered: None,
            shown: None,
            shown_since: Instant::now(),
            modals: Vec::new(),
            next_modal: 1,
            status: None,
            filtering: false,
            busy: 0,
            regions: Regions::default(),
            quit: false,
            clipboard: None,
            tx,
            rx,
            epoch: 0,
            last_poll: Instant::now(),
        }
    }

    /// Switches repository, forgetting everything about the previous one.
    pub fn reset(&mut self, gh: Gh, repo: RepoInfo) {
        let epoch = self.epoch + 1;
        let (section, regions, next_modal) = (self.section, self.regions, self.next_modal);
        let (settings, config, quota) =
            (self.settings.clone(), self.config_path.take(), self.quota);
        let (asked, backed_off) = (self.quota_asked, self.backed_off);
        let seen = std::mem::take(&mut self.labels_seen);
        *self = App::new(gh, repo);
        (self.settings, self.config_path, self.quota) = (settings, config, quota);
        (self.quota_asked, self.backed_off) = (asked, backed_off);
        self.labels_seen = seen;
        self.epoch = epoch;
        self.section = section;
        self.regions = regions;
        self.next_modal = next_modal;
        self.load(section);
        self.check_labels();
    }

    // ----- background work -----

    /// Runs `job` on its own thread and hands the result back to the UI thread.
    pub fn spawn<T: Send + 'static>(
        &mut self,
        job: impl FnOnce(Gh) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut App, Result<T>) + Send + 'static,
    ) {
        let gh = self.gh.clone();
        let tx = self.tx.clone();
        let epoch = self.epoch;
        self.busy += 1;
        std::thread::spawn(move || {
            let result = job(gh);
            // The receiver is gone only when the program is exiting.
            let _ = tx.send((epoch, Box::new(move |app: &mut App| done(app, result))));
        });
    }

    /// Applies finished work. Returns true if anything arrived.
    pub fn receive(&mut self) -> bool {
        let mut any = false;
        while let Ok((epoch, apply)) = self.rx.try_recv() {
            if epoch == self.epoch {
                self.busy = self.busy.saturating_sub(1);
                apply(self);
                self.rendered = None;
                any = true;
            }
        }
        any
    }

    pub fn pane(&self) -> &Pane {
        &self.panes[self.section.index()]
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.section.index()]
    }

    pub fn load(&mut self, section: Section) {
        if self.detached() {
            return;
        }
        let pane = &mut self.panes[section.index()];
        pane.loading = true;
        pane.error = None;
        pane.generation += 1;
        // Replies to a page or a poll asked for earlier are now out of date.
        pane.paging.loading = false;
        pane.paging.polling = false;
        let generation = pane.generation;
        // Every page held is read again, so that a refresh drops none of them.
        let pages = pane.paging.wanted();
        macro_rules! fetch {
            ($job:expr, $store:expr) => {
                self.spawn($job, move |app, result| {
                    if app.panes[section.index()].generation != generation {
                        return;
                    }
                    let keep = app.selected_id(section);
                    let error = match result {
                        Ok(value) => {
                            #[allow(clippy::redundant_closure_call)]
                            ($store)(app, value);
                            None
                        }
                        Err(e) => {
                            let text = format!("{e:#}");
                            app.note_failure(&text);
                            Some(text)
                        }
                    };
                    let pane = &mut app.panes[section.index()];
                    pane.loading = false;
                    pane.loaded = true;
                    pane.error = error;
                    app.reselect(section, keep);
                    app.show_pinned(section);
                })
            };
        }
        macro_rules! fetch_pages {
            ($field:ident, $page:expr) => {
                fetch!(
                    move |gh| first_pages(pages, |after| $page(&gh, after)),
                    |a: &mut App, (all, read): (Page<_>, usize)| {
                        a.$field = all.items;
                        a.panes[section.index()].paging.replaced(read, all.next);
                    }
                )
            };
        }
        match section {
            Section::Issues => {
                let state = ISSUE_STATES[self.issue_state];
                fetch_pages!(issues, |gh: &Gh, after| gh.issues_page(state, after))
            }
            Section::Pulls => {
                let state = PULL_STATES[self.pull_state];
                fetch_pages!(pulls, |gh: &Gh, after| gh.pulls_page(state, after))
            }
            Section::Runs => {
                let workflow = self.run_filter.as_ref().map(|f| f.0);
                fetch!(
                    move |gh| {
                        let names = gh.workflow_names();
                        first_pages(pages, |after| gh.runs_page(workflow, &names, after))
                    },
                    |a: &mut App, (all, read): (Page<_>, usize)| {
                        a.runs = all.items;
                        a.panes[section.index()].paging.replaced(read, all.next);
                    }
                )
            }
            Section::Workflows => {
                fetch_pages!(workflows, |gh: &Gh, after| gh.workflows_page(after))
            }
            Section::Runners => fetch_pages!(runners, |gh: &Gh, after| gh.runners_page(after)),
            Section::Labels => fetch!(move |gh| gh.labels(), |a: &mut App, v| a.labels = v),
            Section::Files => {
                let branch = self.files_ref.clone();
                fetch!(move |gh| gh.tree(&branch), |a: &mut App, v| {
                    a.tree = v;
                    a.rebuild_files();
                })
            }
            Section::Roadmap => {
                let job = self.roadmap_job();
                fetch!(job, |a: &mut App, v| a.set_roadmap(v))
            }
        }
    }

    pub fn show_section(&mut self, section: Section) {
        self.section = section;
        self.filtering = false;
        if !self.pane().loaded && !self.pane().loading {
            self.load(section);
        }
    }

    /// Reloads the current list and marks everything read so far as out of date.
    /// With the setting on, also labels open pull requests from their issues.
    pub fn refresh(&mut self) {
        self.invalidate_details();
        self.load(self.section);
        self.auto_label();
    }

    pub fn invalidate_details(&mut self) {
        for d in self.details.values_mut() {
            d.stale = true;
            d.loading = false;
            d.generation += 1;
        }
        self.rendered = None;
    }

    // ----- selection -----

    fn row_text(&self, section: Section, i: usize) -> String {
        let people = |l: &[Label], a: &Option<User>| {
            let mut s: String = l.iter().map(|l| format!(" {}", l.name)).collect();
            if let Some(a) = a {
                s.push_str(&format!(" @{}", a.login));
            }
            s
        };
        match section {
            Section::Issues => {
                let x = &self.issues[i];
                format!("#{} {}{}", x.number, x.title, people(&x.labels, &x.author))
            }
            Section::Pulls => {
                let x = &self.pulls[i];
                format!(
                    "#{} {} {}{}",
                    x.number,
                    x.title,
                    x.head_ref_name,
                    people(&x.labels, &x.author)
                )
            }
            Section::Runs => {
                let x = &self.runs[i];
                format!(
                    "{} {} {} {} {}",
                    x.display_title,
                    x.workflow_name,
                    x.head_branch,
                    x.outcome(),
                    x.event
                )
            }
            Section::Workflows => {
                let x = &self.workflows[i];
                format!("{} {} {}", x.name, x.path, x.state)
            }
            Section::Labels => {
                let x = &self.labels[i];
                format!("{} {}", x.name, x.description.as_deref().unwrap_or(""))
            }
            Section::Files => self.file_rows[i].path.clone(),
            Section::Runners => runners::row_text(&self.runners[i]),
            Section::Roadmap => self.roadmap_row_text(i),
        }
    }

    fn count(&self, section: Section) -> usize {
        match section {
            Section::Issues => self.issues.len(),
            Section::Pulls => self.pulls.len(),
            Section::Runs => self.runs.len(),
            Section::Workflows => self.workflows.len(),
            Section::Labels => self.labels.len(),
            Section::Files => self.file_rows.len(),
            Section::Runners => self.runners.len(),
            Section::Roadmap => self.roadmap.rows.len(),
        }
    }

    /// Indices of the rows that pass the section's filter.
    pub fn visible(&self, section: Section) -> Vec<usize> {
        let needle = self.panes[section.index()].filter.to_lowercase();
        let all = 0..self.count(section);
        if section == Section::Files {
            // The file rows are already filtered, as filtering flattens the tree.
            return all.collect();
        }
        all.filter(|&i| {
            (section != Section::Runners || self.runner_shown(i))
                && (needle.is_empty() || self.row_text(section, i).to_lowercase().contains(&needle))
        })
        .collect()
    }

    pub fn selected_index(&self, section: Section) -> Option<usize> {
        let visible = self.visible(section);
        let pos = self.panes[section.index()]
            .selected
            .min(visible.len().saturating_sub(1));
        visible.get(pos).copied()
    }

    fn id_at(&self, section: Section, i: usize) -> String {
        match section {
            Section::Issues => self.issues[i].number.to_string(),
            Section::Pulls => self.pulls[i].number.to_string(),
            Section::Runs => self.runs[i].database_id.to_string(),
            Section::Workflows => self.workflows[i].id.to_string(),
            Section::Labels => self.labels[i].name.clone(),
            Section::Files => self.file_rows[i].path.clone(),
            Section::Runners => self.runners[i].id.to_string(),
            Section::Roadmap => self.roadmap_id(i),
        }
    }

    pub fn selected_id(&self, section: Section) -> Option<String> {
        self.selected_index(section).map(|i| self.id_at(section, i))
    }

    /// Keeps the same item selected after its list has changed.
    pub fn reselect(&mut self, section: Section, id: Option<String>) {
        let visible = self.visible(section);
        let found = id.and_then(|id| visible.iter().position(|&i| self.id_at(section, i) == id));
        let pane = &mut self.panes[section.index()];
        pane.selected = found
            .unwrap_or(pane.selected)
            .min(visible.len().saturating_sub(1));
    }

    pub fn issue(&self) -> Option<&Issue> {
        self.selected_index(Section::Issues)
            .map(|i| &self.issues[i])
    }

    pub fn pull(&self) -> Option<&PullRequest> {
        self.selected_index(Section::Pulls).map(|i| &self.pulls[i])
    }

    pub fn run(&self) -> Option<&Run> {
        self.selected_index(Section::Runs).map(|i| &self.runs[i])
    }

    pub fn workflow(&self) -> Option<&Workflow> {
        self.selected_index(Section::Workflows)
            .map(|i| &self.workflows[i])
    }

    pub fn label(&self) -> Option<&Label> {
        self.selected_index(Section::Labels)
            .map(|i| &self.labels[i])
    }

    pub fn runner(&self) -> Option<&Runner> {
        self.selected_index(Section::Runners)
            .map(|i| &self.runners[i])
    }

    pub fn file_row(&self) -> Option<&FileRow> {
        self.selected_index(Section::Files)
            .map(|i| &self.file_rows[i])
    }

    /// What the reading pane should be showing.
    pub fn current_key(&self) -> Option<Key> {
        match self.section {
            Section::Issues => self.issue().map(|i| Key::Issue(i.number)),
            Section::Pulls => self.pull().map(|p| {
                if self.pull_diff {
                    Key::Diff(p.number)
                } else {
                    Key::Pull(p.number)
                }
            }),
            Section::Runs => self.run().map(|r| match self.log_view {
                LogView::Jobs => Key::Run(r.database_id),
                LogView::Failed => Key::Log(r.database_id, true),
                LogView::Full => Key::Log(r.database_id, false),
            }),
            Section::Workflows => self
                .workflow()
                .filter(|w| w.has_file())
                .map(|w| Key::Workflow(w.path.clone())),
            Section::Files => self.file_row().filter(|r| !r.is_dir).and_then(|r| {
                // Staged files are shown from memory.
                if self.staged.contains_key(&r.path) {
                    return None;
                }
                r.sha.as_ref().map(|sha| Key::Blob {
                    path: r.path.clone(),
                    sha: sha.clone(),
                })
            }),
            Section::Labels => None,
            // Only a busy runner needs a look at GitHub; the rest is in the list.
            Section::Runners => self
                .runner()
                .filter(|r| r.working())
                .map(|r| Key::RunnerJob(r.id)),
            Section::Roadmap => match self.roadmap_row() {
                Some(roadmap::Row::Issue(_, _, n)) => {
                    let info = self.roadmap.states.as_ref().and_then(|s| s.get(&n));
                    Some(if info.is_some_and(|i| i.is_pull) {
                        Key::RoadmapPull(n)
                    } else {
                        Key::RoadmapIssue(n)
                    })
                }
                _ => None,
            },
        }
    }

    fn fetch_detail(&mut self, key: Key) {
        if let Key::RunnerJob(_) = key
            && let Some(why) = self.auto_paused()
        {
            // The search may take many calls, so it waits like automatic refreshing.
            let entry = self.details.entry(key).or_default();
            entry.stale = false;
            entry.error = Some(format!("Not looking for the job now: {why}."));
            self.rendered = None;
            return;
        }
        let entry = self.details.entry(key.clone()).or_default();
        entry.loading = true;
        entry.stale = false;
        entry.generation += 1;
        let generation = entry.generation;
        let wanted = key.clone();
        let default_branch = self.repo.default_branch.clone();
        let reserve = self.settings.reserve_percent;
        let roadmap_repo = self.roadmap.repo.clone();
        self.rendered = None;
        self.spawn(
            move |gh| {
                Ok(match &wanted {
                    Key::Issue(n) => Data::Issue(Box::new(gh.issue(*n)?)),
                    Key::Pull(n) => Data::Pull(Box::new(gh.pull(*n)?)),
                    Key::Diff(n) => Data::Text(gh.pull_diff(*n)?),
                    Key::Run(id) => Data::Run(Box::new(gh.run_view(*id)?)),
                    Key::Log(id, failed) => Data::Text(gh.run_log(*id, *failed)?),
                    Key::Workflow(path) => Data::Text(gh.file(path, &default_branch)?.text),
                    Key::Blob { sha, .. } => Data::Text(gh.blob_text(sha)?),
                    Key::RoadmapIssue(n) => {
                        Data::Issue(Box::new(gh.for_repo(&roadmap_repo)?.issue(*n)?))
                    }
                    Key::RoadmapPull(n) => {
                        Data::Pull(Box::new(gh.for_repo(&roadmap_repo)?.pull(*n)?))
                    }
                    Key::RunnerJob(id) => {
                        // Nothing else may have read the quota yet, and the search can
                        // take many calls. GitHub does not count this question.
                        if reserve > 0
                            && let Ok(quota) = gh.quota()
                            && let Some(why) = preferences::quota_low(&quota, reserve)
                        {
                            anyhow::bail!("Not looking for the job now: {why}.");
                        }
                        Data::RunnerJob(gh.runner_job(*id)?.map(Box::new))
                    }
                })
            },
            move |app, result| {
                let Some(entry) = app.details.get_mut(&key) else {
                    return;
                };
                if entry.generation != generation {
                    return;
                }
                entry.loading = false;
                match result {
                    Ok(data) => {
                        entry.data = Some(data);
                        entry.error = None;
                    }
                    Err(e) => entry.error = Some(format!("{e:#}")),
                }
            },
        );
    }

    /// Periodic housekeeping. Returns true if the screen needs redrawing.
    pub fn tick(&mut self) -> bool {
        let mut redraw = self.tick_stats() | self.offer_labels();
        let key = self.current_key();
        let showing = Some((self.section, self.selected_id(self.section), key.clone()));
        if showing != self.shown {
            self.shown = showing;
            self.shown_since = Instant::now();
            self.detail_scroll = 0;
            self.rendered = None;
            redraw = true;
        }
        if let Some(key) = key {
            let wanted = match self.details.get(&key) {
                None => true,
                Some(d) => d.stale && !d.loading,
            };
            if wanted && self.shown_since.elapsed() >= SETTLE {
                self.fetch_detail(key);
                redraw = true;
            }
        }
        // Follow runs that are still in progress.
        let poll = Duration::from_secs(self.settings.run_refresh);
        let following = self.section == Section::Runs
            && !poll.is_zero()
            && !self.statistics_open()
            && self.runs.iter().any(Run::is_active);
        if following {
            self.watch_quota();
        }
        if following && self.last_poll.elapsed() >= poll {
            self.last_poll = Instant::now();
            if !self.pane().loading && self.auto_paused().is_none() {
                self.poll_runs();
                if let Some(run) = self.run().filter(|r| r.is_active()) {
                    let key = Key::Run(run.database_id);
                    if let Some(d) = self.details.get_mut(&key) {
                        d.stale = true;
                    }
                }
                redraw = true;
            }
        }
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.2.elapsed() > Duration::from_secs(8))
        {
            self.status = None;
            redraw = true;
        }
        redraw
    }

    // ----- messages and dialogs -----

    pub fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.status = Some((text.into(), tone, Instant::now()));
    }

    pub fn open(&mut self, kind: ModalKind) -> u64 {
        let id = self.next_modal;
        self.next_modal += 1;
        self.modals.push(Modal { id, kind });
        id
    }

    pub fn close(&mut self, id: u64) {
        self.modals.retain(|m| m.id != id);
    }

    pub fn error(&mut self, title: &str, text: impl Into<String>) {
        self.open(ModalKind::Message {
            title: title.to_string(),
            text: text.into(),
            error: true,
            scroll: 0,
        });
    }

    /// Performs a change on GitHub. While it runs, the dialog that asked for it
    /// stays open; if it fails the dialog keeps the user's input and shows why.
    pub fn mutate(
        &mut self,
        modal: Option<u64>,
        doing: &str,
        reload: &'static [Section],
        job: impl FnOnce(Gh) -> Result<String> + Send + 'static,
    ) {
        self.say(Tone::Info, format!("{doing}…"));
        self.set_busy(modal, true, None);
        self.spawn(job, move |app, result| match result {
            Ok(message) => {
                if let Some(id) = modal {
                    app.close(id);
                }
                app.say(Tone::Good, message);
                app.after_change(reload);
            }
            Err(e) => {
                let text = format!("{e:#}");
                app.say(Tone::Bad, "Failed");
                if !app.set_busy(modal, false, Some(text.clone())) {
                    app.error("GitHub refused", text);
                }
            }
        });
    }

    pub fn after_change(&mut self, reload: &[Section]) {
        self.invalidate_details();
        self.stats.stale = true;
        for &s in reload {
            if self.panes[s.index()].loaded || s == self.section {
                self.load(s);
            }
        }
    }

    /// Updates a form or picker; false if there is no such dialog.
    fn set_busy(&mut self, modal: Option<u64>, busy: bool, error: Option<String>) -> bool {
        let Some(m) = self.modals.iter_mut().find(|m| Some(m.id) == modal) else {
            return false;
        };
        match &mut m.kind {
            ModalKind::Form(f) => {
                f.busy = busy;
                f.error = error;
            }
            ModalKind::Picker(p) => {
                p.busy = busy;
                p.error = error;
            }
            _ => return false,
        }
        true
    }
}
