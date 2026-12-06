//! Everything the user can ask for, and the dialogs that collect the details.

use std::rc::Rc;

use anyhow::Context;
use serde_json::json;

use crate::gh::token::TokenKind;
use crate::gh::{Gh, Label};
use crate::modal::{Field, Form, ModalKind, PickItem, Picker, Yes};
use crate::workflow::{self, DispatchInput, InputKind};

use super::{App, Data, Focus, ISSUE_STATES, Key, LogView, PULL_STATES, Section, Tone};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    New,
    Edit,
    Comment,
    Labels,
    Assignees,
    ToggleState,
    Delete,
    Merge,
    ToggleDraft,
    Review,
    ToggleDiff,
    CancelRun,
    Rerun,
    RerunFailed,
    RerunDebug,
    CycleLog,
    DeleteRun,
    Dispatch,
    ToggleEnabled,
    ViewRuns,
    GoToRun,
    RemovalToken,
    ClearRunFilter,
    NewFile,
    Unstage,
    UnstageAll,
    Commit,
    SwitchRef,
    StateFilter,
    LoadMore,
    Browser,
    Filter,
    Refresh,
    SwitchRepo,
    Help,
    Quit,
    Statistics,
    Settings,
    RunnerLabels(super::runnerlabels::LabelCmd),
}

type Entry = (char, &'static str, Cmd);

const NEW_WORKFLOW: &str = "name: New workflow

on:
  workflow_dispatch:
    inputs:
      note:
        description: A note for this run
        required: false
        type: string

jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: echo \"${{ inputs.note }}\"
";

const LABEL_COLORS: &str = "6 hex digits, e.g. d73a4a (red) 0e8a16 (green) 1d76db (blue)";

fn names(labels: &[Label]) -> Vec<String> {
    labels.iter().map(|l| l.name.clone()).collect()
}

/// What was added to and removed from `before` to arrive at `after`.
fn changes(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let missing =
        |from: &[String], of: &[String]| of.iter().filter(|x| !from.contains(x)).cloned().collect();
    (missing(before, after), missing(after, before))
}

impl App {
    /// The commands that apply to what is selected, with their keys.
    pub fn commands(&self) -> Vec<Entry> {
        use Cmd::*;
        let mut list: Vec<Entry> = Vec::new();
        match self.section {
            Section::Issues => {
                list.push(('n', "New issue", New));
                if let Some(i) = self.issue() {
                    let toggle = if i.state == "OPEN" { "Close" } else { "Reopen" };
                    list.extend([
                        ('e', "Edit title and body", Edit),
                        ('c', "Comment", Comment),
                        ('L', "Labels", Labels),
                        ('A', "Assignees", Assignees),
                        ('x', toggle, ToggleState),
                        ('D', "Delete issue", Delete),
                        ('o', "Open in browser", Browser),
                    ]);
                }
                list.extend([
                    ('f', "Cycle state filter", StateFilter),
                    ('M', "Load more", LoadMore),
                ]);
            }
            Section::Pulls => {
                list.push(('n', "New pull request", New));
                if let Some(p) = self.pull() {
                    list.extend([
                        (
                            'd',
                            if self.pull_diff {
                                "Show summary"
                            } else {
                                "Show diff"
                            },
                            ToggleDiff,
                        ),
                        ('e', "Edit title and body", Edit),
                        ('c', "Comment", Comment),
                        ('L', "Labels", Labels),
                        ('A', "Assignees", Assignees),
                    ]);
                    if p.state == "OPEN" {
                        let draft = if p.is_draft {
                            "Mark ready"
                        } else {
                            "Convert to draft"
                        };
                        list.extend([
                            ('v', "Review", Review),
                            ('m', "Merge", Merge),
                            ('t', draft, ToggleDraft),
                            ('x', "Close", ToggleState),
                        ]);
                    } else if p.state == "CLOSED" {
                        list.push(('x', "Reopen", ToggleState));
                    }
                    if !p.is_cross_repository {
                        let what = if p.state == "OPEN" {
                            "Delete (close and remove branch)"
                        } else {
                            "Delete head branch"
                        };
                        list.push(('D', what, Delete));
                    }
                    list.push(('o', "Open in browser", Browser));
                }
                list.extend([
                    ('f', "Cycle state filter", StateFilter),
                    ('M', "Load more", LoadMore),
                ]);
            }
            Section::Runs => {
                if let Some(r) = self.run() {
                    list.push(('v', "View: jobs / failed log / full log", CycleLog));
                    if r.is_active() {
                        list.push(('s', "Stop (cancel) run", CancelRun));
                    } else {
                        list.push(('x', "Restart all jobs", Rerun));
                        if r.conclusion.as_deref() != Some("success") {
                            list.push(('X', "Restart failed jobs", RerunFailed));
                        }
                        list.extend([
                            ('b', "Restart with debug logging", RerunDebug),
                            ('D', "Delete run", DeleteRun),
                        ]);
                    }
                    list.push(('o', "Open in browser", Browser));
                }
                if self.run_filter.is_some() {
                    list.push(('w', "Show runs of all workflows", ClearRunFilter));
                }
                list.push(('M', "Load more", LoadMore));
            }
            Section::Workflows => {
                if let Some(w) = self.workflow() {
                    let enabled = w.state == "active";
                    if enabled && w.has_file() {
                        list.push(('t', "Trigger a run", Dispatch));
                    }
                    list.extend([
                        ('v', "View its runs", ViewRuns),
                        (
                            'E',
                            if enabled { "Disable" } else { "Enable" },
                            ToggleEnabled,
                        ),
                        ('o', "Open in browser", Browser),
                    ]);
                    if w.has_file() {
                        list.push(('e', "Edit workflow file", Edit));
                    }
                }
                list.push(('n', "New workflow file", NewFile));
                list.push(('M', "Load more", LoadMore));
                if !self.staged.is_empty() {
                    list.push(('C', "Commit staged files & open PR", Commit));
                }
            }
            Section::Files => {
                list.push(('n', "New file", NewFile));
                if let Some(r) = self.file_row().filter(|r| !r.is_dir) {
                    list.extend([('e', "Edit", Edit), ('D', "Delete (staged)", Delete)]);
                    if self.staged.contains_key(&r.path) {
                        list.push(('u', "Unstage", Unstage));
                    }
                }
                if !self.staged.is_empty() {
                    list.extend([
                        ('C', "Commit staged files & open PR", Commit),
                        ('U', "Unstage everything", UnstageAll),
                    ]);
                }
                list.push(('b', "Switch branch", SwitchRef));
            }
            Section::Labels => {
                list.push(('n', "New label", New));
                if self.label().is_some() {
                    list.extend([('e', "Edit label", Edit), ('D', "Delete label", Delete)]);
                }
            }
            Section::Runners => {
                self.runner_commands(&mut list);
                self.token_commands(&mut list);
            }
            Section::Roadmap => {
                if let Some(super::roadmap::Row::Issue(..)) = self.roadmap_row() {
                    list.push(('o', "Open in browser", Browser));
                }
            }
        }
        list.extend([
            ('S', "Statistics window", Statistics),
            (',', "Settings", Settings),
            ('/', "Filter list", Filter),
            ('r', "Refresh", Refresh),
            ('R', "Switch repository", SwitchRepo),
            ('?', "Help", Help),
            ('q', "Quit", Quit),
        ]);
        list
    }

    pub fn open_menu(&mut self) {
        let items = self
            .commands()
            .into_iter()
            .map(|(k, l, c)| (k, l.to_string(), c))
            .collect();
        self.open(ModalKind::Menu {
            title: format!("{} actions", self.section.title()),
            items,
            selected: 0,
        });
    }

    pub fn perform(&mut self, cmd: Cmd) {
        let always = [Cmd::SwitchRepo, Cmd::Help, Cmd::Quit, Cmd::Settings];
        if self.detached() && !always.contains(&cmd) {
            self.open_switcher();
            return;
        }
        match cmd {
            Cmd::Refresh => self.refresh(),
            Cmd::Statistics => self.open_stats(),
            Cmd::Settings => self.settings_form(),
            Cmd::Help => {
                self.open(ModalKind::Help { scroll: 0 });
            }
            Cmd::Quit => self.request_quit(),
            Cmd::Filter => {
                self.focus = Focus::List;
                self.filtering = true;
            }
            Cmd::SwitchRepo => self.open_switcher(),
            Cmd::StateFilter => match self.section {
                Section::Issues => {
                    self.issue_state = (self.issue_state + 1) % ISSUE_STATES.len();
                    self.restart(Section::Issues);
                }
                Section::Pulls => {
                    self.pull_state = (self.pull_state + 1) % PULL_STATES.len();
                    self.restart(Section::Pulls);
                }
                Section::Runners => self.cycle_runner_state(),
                _ => {}
            },
            Cmd::LoadMore => {
                if !self.paging(self.section).has_more() {
                    self.say(Tone::Info, "Everything is loaded");
                }
                self.load_more(self.section, true);
            }
            Cmd::New => match self.section {
                Section::Issues => self.new_issue_form(),
                Section::Pulls => self.new_pull_form(),
                Section::Labels => self.label_form(None),
                Section::Runners => self.ask_runner_token(TokenKind::Registration),
                _ => {}
            },
            Cmd::RemovalToken => self.ask_runner_token(TokenKind::Removal),
            Cmd::Edit => self.edit(),
            Cmd::Comment => self.comment_form(),
            Cmd::Labels => self.label_picker(),
            Cmd::Assignees => self.assignee_picker(),
            Cmd::ToggleState => self.confirm_state(),
            Cmd::Delete => self.confirm_delete(),
            Cmd::Merge => self.merge_form(),
            Cmd::ToggleDraft => {
                let Some(p) = self.pull() else { return };
                let (n, ready) = (p.number, p.is_draft);
                let what = if ready {
                    "Mark ready for review"
                } else {
                    "Convert to draft"
                };
                self.confirm(what, format!("{what}: pull request #{n}?"), move |app| {
                    app.mutate(None, "Updating", &[Section::Pulls], move |gh| {
                        gh.set_ready(n, ready)?;
                        Ok(format!("Updated #{n}"))
                    });
                });
            }
            Cmd::Review => self.review_form(),
            Cmd::ToggleDiff => {
                self.pull_diff = !self.pull_diff;
                self.focus = Focus::Detail;
            }
            Cmd::CycleLog => {
                self.log_view = match self.log_view {
                    LogView::Jobs => LogView::Failed,
                    LogView::Failed => LogView::Full,
                    LogView::Full => LogView::Jobs,
                };
                self.focus = Focus::Detail;
            }
            Cmd::CancelRun => self.confirm_run("Cancel run", |gh, id| gh.cancel_run(id)),
            Cmd::Rerun => self.confirm_run("Restart all jobs", |gh, id| gh.rerun(id, false, false)),
            Cmd::RerunFailed => {
                self.confirm_run("Restart failed jobs", |gh, id| gh.rerun(id, true, false))
            }
            Cmd::RerunDebug => self.confirm_run("Restart with debug logging", |gh, id| {
                gh.rerun(id, false, true)
            }),
            Cmd::DeleteRun => self.confirm_run("Delete run", |gh, id| gh.delete_run(id)),
            Cmd::Dispatch => self.prepare_dispatch(),
            Cmd::ToggleEnabled => {
                let Some(w) = self.workflow() else { return };
                let (id, name, enable) = (w.id, w.name.clone(), w.state != "active");
                let verb = if enable { "Enable" } else { "Disable" };
                self.confirm(verb, format!("{verb} workflow “{name}”?"), move |app| {
                    let name = name.clone();
                    app.mutate(
                        None,
                        "Updating workflow",
                        &[Section::Workflows],
                        move |gh| {
                            gh.set_workflow_enabled(id, enable)?;
                            Ok(format!("{verb}d {name}"))
                        },
                    );
                });
            }
            Cmd::ViewRuns => {
                let Some(w) = self.workflow() else { return };
                self.run_filter = Some((w.id, w.name.clone()));
                self.section = Section::Runs;
                self.restart(Section::Runs);
            }
            Cmd::GoToRun => self.go_to_run(),
            Cmd::RunnerLabels(c) => self.runner_label_command(c),
            Cmd::ClearRunFilter => {
                self.run_filter = None;
                self.restart(Section::Runs);
            }
            Cmd::NewFile => {
                if self.section == Section::Workflows {
                    self.new_file_form(".github/workflows/new.yml", NEW_WORKFLOW);
                } else {
                    let dir = match self.file_row() {
                        Some(r) if r.is_dir => format!("{}/", r.path),
                        Some(r) => r
                            .path
                            .rsplit_once('/')
                            .map(|p| format!("{}/", p.0))
                            .unwrap_or_default(),
                        None => String::new(),
                    };
                    self.new_file_form(&dir, "");
                }
            }
            Cmd::Unstage => {
                if let Some(path) = self.file_row().map(|r| r.path.clone()) {
                    self.unstage(&path);
                }
            }
            Cmd::UnstageAll => {
                self.confirm("Unstage everything", "Discard all staged edits?", |app| {
                    app.staged.clear();
                    app.rebuild_files();
                });
            }
            Cmd::Commit => self.commit_form(),
            Cmd::SwitchRef => self.branch_picker(),
            Cmd::Browser => self.browse(),
        }
    }

    pub fn request_quit(&mut self) {
        if self.staged.is_empty() {
            self.quit = true;
        } else {
            let text = format!(
                "{} staged file(s) have not been committed. Quit anyway?",
                self.staged.len()
            );
            self.confirm("Quit", text, |app| app.quit = true);
        }
    }

    pub fn confirm(
        &mut self,
        title: &str,
        text: impl Into<String>,
        on_yes: impl Fn(&mut App) + 'static,
    ) {
        let on_yes: Yes = Rc::new(on_yes);
        self.open(ModalKind::Confirm {
            title: title.to_string(),
            text: text.into(),
            on_yes,
            on_no: None,
            scroll: 0,
            unseen: None,
        });
    }

    /// Shows a message in an open form; false if there is no such form.
    pub fn form_error(&mut self, id: u64, message: &str) -> bool {
        for m in &mut self.modals {
            if let (true, ModalKind::Form(f)) = (m.id == id, &mut m.kind) {
                f.error = Some(message.to_string());
                f.busy = false;
                return true;
            }
        }
        false
    }

    pub fn lock_form(&mut self, id: u64) {
        for m in &mut self.modals {
            if let (true, ModalKind::Form(f)) = (m.id == id, &mut m.kind) {
                f.busy = true;
                f.error = None;
            }
        }
    }

    /// Fetches something a dialog needs, then opens it. The reply is dropped if the
    /// user has moved to another section or opened another dialog meanwhile.
    pub(super) fn then_open<T: Send + 'static>(
        &mut self,
        job: impl FnOnce(Gh) -> anyhow::Result<T> + Send + 'static,
        open: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let section = self.section;
        self.say(Tone::Info, "Loading…");
        self.spawn(job, move |app, result| match result {
            Ok(value) => {
                if app.section == section && app.modals.is_empty() {
                    app.status = None;
                    open(app, value);
                }
            }
            Err(e) => app.error("Could not load", format!("{e:#}")),
        });
    }

    fn new_issue_form(&mut self) {
        let form = Form::new(
            "New issue",
            "Create issue",
            vec![
                Field::line("Title", ""),
                Field::area("Body (Markdown)", ""),
                Field::line("Labels", "").hint("comma separated, optional"),
            ],
            |app, v, id| {
                let (title, body) = (v[0].trim().to_string(), v[1].clone());
                let labels: Vec<String> = v[2]
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                if title.is_empty() {
                    app.form_error(id, "A title is required");
                    return;
                }
                app.mutate(Some(id), "Creating issue", &[Section::Issues], move |gh| {
                    let n = gh.create_issue(&title, &body, &labels)?;
                    Ok(format!("Created issue #{n}"))
                });
            },
        );
        self.open(ModalKind::Form(form));
    }

    fn new_pull_form(&mut self) {
        self.then_open(
            |gh| gh.branches(),
            |app, branches| {
                let default = app.repo.default_branch.clone();
                let form = Form::new(
                    "New pull request",
                    "Create pull request",
                    vec![
                        Field::line("Head branch", "")
                            .hint("an existing branch on GitHub; ↑↓ completes")
                            .suggest(branches.clone()),
                        Field::line("Base branch", &default)
                            .hint("↑↓ completes")
                            .suggest(branches),
                        Field::line("Title", ""),
                        Field::area("Body (Markdown)", ""),
                        Field::toggle("Draft", false),
                    ],
                    |app, v, id| {
                        let head = v[0].trim().to_string();
                        let base = v[1].trim().to_string();
                        let title = v[2].trim().to_string();
                        let (body, draft) = (v[3].clone(), v[4] == "true");
                        if head.is_empty() || base.is_empty() || title.is_empty() {
                            app.form_error(id, "Head, base and title are required");
                            return;
                        }
                        app.mutate(
                            Some(id),
                            "Creating pull request",
                            &[Section::Pulls],
                            move |gh| {
                                let n = gh.create_pull(&title, &body, &head, &base, draft)?;
                                Ok(format!("Created pull request #{n}"))
                            },
                        );
                    },
                );
                app.open(ModalKind::Form(form));
            },
        );
    }

    fn edit(&mut self) {
        match self.section {
            Section::Issues | Section::Pulls => self.edit_item(),
            Section::Labels => {
                let label = self.label().cloned();
                if label.is_some() {
                    self.label_form(label);
                }
            }
            Section::Files => {
                if let Some(path) = self
                    .file_row()
                    .filter(|r| !r.is_dir)
                    .map(|r| r.path.clone())
                {
                    self.edit_file(&path);
                }
            }
            Section::Workflows => {
                let Some(w) = self.workflow() else { return };
                if w.path.starts_with("dynamic/") {
                    self.say(
                        Tone::Info,
                        "GitHub generates this workflow; it has no file to edit",
                    );
                    return;
                }
                let path = w.path.clone();
                if self.staged.is_empty() && self.files_ref != self.repo.default_branch {
                    self.set_files_ref(self.repo.default_branch.clone());
                }
                self.edit_file(&path);
            }
            Section::Runs | Section::Runners | Section::Roadmap => {}
        }
    }

    /// Edits title and body, starting from a fresh copy so that nothing is lost.
    fn edit_item(&mut self) {
        let pull = self.section == Section::Pulls;
        let number = if pull {
            self.pull().map(|p| p.number)
        } else {
            self.issue().map(|i| i.number)
        };
        let Some(number) = number else { return };
        self.then_open(
            move |gh| {
                Ok(if pull {
                    let p = gh.pull(number)?;
                    (p.title, p.body)
                } else {
                    let i = gh.issue(number)?;
                    (i.title, i.body)
                })
            },
            move |app, (title, body)| {
                let (old_title, old_body) = (title.clone(), body.replace("\r\n", "\n"));
                let form = Form::new(
                    format!("Edit #{number}"),
                    "Save",
                    vec![
                        Field::line("Title", &title),
                        Field::area("Body (Markdown)", &body),
                    ],
                    move |app, v, id| {
                        let title = v[0].trim().to_string();
                        if title.is_empty() {
                            app.form_error(id, "A title is required");
                            return;
                        }
                        // Send only what changed.
                        let mut fields = serde_json::Map::new();
                        if title != old_title {
                            fields.insert("title".into(), json!(title));
                        }
                        if v[1] != old_body {
                            fields.insert("body".into(), json!(v[1]));
                        }
                        if fields.is_empty() {
                            app.close(id);
                            return;
                        }
                        let reload: &[Section] = if pull {
                            &[Section::Pulls]
                        } else {
                            &[Section::Issues]
                        };
                        app.mutate(Some(id), "Saving", reload, move |gh| {
                            gh.patch_issue(number, fields.into())?;
                            Ok(format!("Saved #{number}"))
                        });
                    },
                );
                app.open(ModalKind::Form(form));
            },
        );
    }

    /// The selected issue or pull request as (`gh` noun, number, list to reload).
    fn item(&self) -> Option<(&'static str, u64, &'static [Section])> {
        match self.section {
            Section::Issues => self
                .issue()
                .map(|i| ("issue", i.number, &[Section::Issues][..])),
            Section::Pulls => self.pull().map(|p| ("pr", p.number, &[Section::Pulls][..])),
            _ => None,
        }
    }

    fn comment_form(&mut self) {
        let Some((kind, n, reload)) = self.item() else {
            return;
        };
        let form = Form::new(
            format!("Comment on #{n}"),
            "Post comment",
            vec![Field::area("Comment (Markdown)", "")],
            move |app, v, id| {
                let body = v[0].clone();
                if body.trim().is_empty() {
                    app.form_error(id, "The comment is empty");
                    return;
                }
                app.mutate(Some(id), "Posting", reload, move |gh| {
                    gh.comment(kind, n, &body)?;
                    Ok(format!("Commented on #{n}"))
                });
            },
        );
        self.open(ModalKind::Form(form));
    }

    fn label_picker(&mut self) {
        let Some((kind, n, reload)) = self.item() else {
            return;
        };
        self.then_open(
            // Read the item afresh: the list may be minutes old.
            move |gh| {
                let current = if kind == "pr" {
                    gh.pull(n)?.labels
                } else {
                    gh.issue(n)?.labels
                };
                Ok((gh.labels()?, names(&current)))
            },
            move |app, (labels, current)| {
                if labels.is_empty() {
                    app.say(
                        Tone::Info,
                        "This repository has no labels yet; create one under Labels",
                    );
                    return;
                }
                let items = labels
                    .iter()
                    .map(|l| PickItem {
                        value: l.name.clone(),
                        label: l.name.clone(),
                        color: Some(l.color.clone()),
                    })
                    .collect();
                let before = current.clone();
                let picker = Picker::new(
                    format!("Labels of #{n}"),
                    items,
                    true,
                    &current,
                    move |app, chosen, id| {
                        let (add, remove) = changes(&before, &chosen);
                        app.mutate(Some(id), "Updating labels", reload, move |gh| {
                            gh.change_labels(n, &add, &remove)?;
                            Ok(format!("Updated labels of #{n}"))
                        });
                    },
                );
                app.open(ModalKind::Picker(picker));
            },
        );
    }

    fn assignee_picker(&mut self) {
        let Some((kind, n, reload)) = self.item() else {
            return;
        };
        self.then_open(
            move |gh| {
                let current = if kind == "pr" {
                    gh.pull(n)?.assignees
                } else {
                    gh.issue(n)?.assignees
                };
                let current: Vec<String> = current.into_iter().map(|u| u.login).collect();
                Ok((gh.assignable_users()?, current))
            },
            move |app, (users, current)| {
                let mut logins: Vec<String> = users.into_iter().map(|u| u.login).collect();
                // Keep people who are assigned but no longer assignable visible.
                logins.extend(changes(&logins, &current).0);
                let items = logins.iter().map(|l| PickItem::plain(l)).collect();
                let before = current.clone();
                let picker = Picker::new(
                    format!("Assignees of #{n}"),
                    items,
                    true,
                    &current,
                    move |app, chosen, id| {
                        let (add, remove) = changes(&before, &chosen);
                        app.mutate(Some(id), "Updating assignees", reload, move |gh| {
                            gh.change_assignees(n, &add, &remove)?;
                            Ok(format!("Updated assignees of #{n}"))
                        });
                    },
                );
                app.open(ModalKind::Picker(picker));
            },
        );
    }

    fn confirm_state(&mut self) {
        let Some((kind, n, reload)) = self.item() else {
            return;
        };
        let state = match self.section {
            Section::Issues => self.issue().map(|i| i.state.clone()),
            _ => self.pull().map(|p| p.state.clone()),
        };
        let open = state.as_deref() != Some("OPEN");
        let verb = if open { "Reopen" } else { "Close" };
        self.confirm(verb, format!("{verb} #{n}?"), move |app| {
            app.mutate(None, "Updating", reload, move |gh| {
                gh.set_open(kind, n, open)?;
                Ok(format!("{} #{n}", if open { "Reopened" } else { "Closed" }))
            });
        });
    }

    fn confirm_delete(&mut self) {
        match self.section {
            Section::Issues => {
                let Some(i) = self.issue() else { return };
                let n = i.number;
                let text = format!(
                    "Permanently delete issue #{n} “{}”?\nThis cannot be undone.",
                    i.title
                );
                self.confirm("Delete issue", text, move |app| {
                    app.mutate(None, "Deleting", &[Section::Issues], move |gh| {
                        gh.delete_issue(n)?;
                        Ok(format!("Deleted issue #{n}"))
                    });
                });
            }
            Section::Pulls => {
                let Some(p) = self.pull().filter(|p| !p.is_cross_repository) else {
                    return;
                };
                let (n, branch, open) = (p.number, p.head_ref_name.clone(), p.state == "OPEN");
                let action = if open {
                    "close it and delete"
                } else {
                    "delete"
                };
                let text = format!(
                    "GitHub does not allow pull requests to be deleted.\nFor #{n} this will {action} the branch “{branch}”."
                );
                self.confirm("Delete pull request branch", text, move |app| {
                    let branch = branch.clone();
                    app.mutate(None, "Deleting", &[Section::Pulls], move |gh| {
                        gh.discard_pull(n, &branch, open)?;
                        Ok(format!("Removed branch {branch} of #{n}"))
                    });
                });
            }
            Section::Labels => {
                let Some(name) = self.label().map(|l| l.name.clone()) else {
                    return;
                };
                let text = format!("Delete label “{name}”? It is removed from every issue and PR.");
                self.confirm("Delete label", text, move |app| {
                    let name = name.clone();
                    app.mutate(
                        None,
                        "Deleting",
                        &[Section::Labels, Section::Issues, Section::Pulls],
                        move |gh| {
                            gh.delete_label(&name)?;
                            Ok(format!("Deleted label {name}"))
                        },
                    );
                });
            }
            Section::Files => {
                if let Some(path) = self
                    .file_row()
                    .filter(|r| !r.is_dir)
                    .map(|r| r.path.clone())
                {
                    self.stage_delete(&path);
                }
            }
            Section::Runs | Section::Workflows | Section::Runners | Section::Roadmap => {}
        }
    }

    fn label_form(&mut self, existing: Option<Label>) {
        let old = existing.as_ref().map(|l| l.name.clone());
        let l = existing.unwrap_or(Label {
            color: "1d76db".into(),
            ..Default::default()
        });
        let form = Form::new(
            if old.is_some() {
                "Edit label"
            } else {
                "New label"
            },
            "Save label",
            vec![
                Field::line("Name", &l.name),
                Field::line("Color", &l.color).hint(LABEL_COLORS),
                Field::line("Description", l.description.as_deref().unwrap_or("")),
            ],
            move |app, v, id| {
                let name = v[0].trim().to_string();
                let color = v[1].trim().trim_start_matches('#').to_lowercase();
                let description = v[2].trim().to_string();
                if name.is_empty() {
                    app.form_error(id, "A name is required");
                    return;
                }
                if color.len() != 6 || !color.chars().all(|c| c.is_ascii_hexdigit()) {
                    app.form_error(id, "The color must be 6 hex digits");
                    return;
                }
                let old = old.clone();
                app.mutate(
                    Some(id),
                    "Saving label",
                    &[Section::Labels, Section::Issues, Section::Pulls],
                    move |gh| {
                        match old {
                            Some(old) => gh.update_label(&old, &name, &color, &description)?,
                            None => gh.create_label(&name, &color, &description)?,
                        }
                        Ok(format!("Saved label {name}"))
                    },
                );
            },
        );
        self.open(ModalKind::Form(form));
    }

    fn merge_form(&mut self) {
        let Some(p) = self.pull() else { return };
        let n = p.number;
        // Prefer the commit shown in the reading pane over the one in the list.
        let head = match self
            .details
            .get(&Key::Pull(n))
            .and_then(|d| d.data.as_ref())
        {
            Some(Data::Pull(seen)) => seen.head_ref_oid.clone(),
            _ => p.head_ref_oid.clone(),
        };
        let form = Form::new(
            format!("Merge #{n} into {}", p.base_ref_name),
            "Merge",
            vec![
                Field::choice("Method", &["merge", "squash", "rebase"], "squash"),
                Field::toggle("Delete branch afterwards", false),
            ],
            move |app, v, id| {
                let (method, delete) = (v[0].clone(), v[1] == "true");
                let head = head.clone();
                app.mutate(Some(id), "Merging", &[Section::Pulls], move |gh| {
                    gh.merge_pull(n, &method, delete, &head)?;
                    Ok(format!("Merge of #{n} accepted"))
                });
            },
        );
        self.open(ModalKind::Form(form));
    }

    fn review_form(&mut self) {
        let Some(n) = self.pull().map(|p| p.number) else {
            return;
        };
        let form = Form::new(
            format!("Review #{n}"),
            "Submit review",
            vec![
                Field::choice(
                    "Verdict",
                    &["comment", "approve", "request-changes"],
                    "comment",
                ),
                Field::area("Comment", ""),
            ],
            move |app, v, id| {
                let (kind, body) = (v[0].clone(), v[1].clone());
                if kind != "approve" && body.trim().is_empty() {
                    app.form_error(id, "A comment is required for this verdict");
                    return;
                }
                app.mutate(
                    Some(id),
                    "Submitting review",
                    &[Section::Pulls],
                    move |gh| {
                        gh.review(n, &kind, &body)?;
                        Ok(format!("Reviewed #{n}"))
                    },
                );
            },
        );
        self.open(ModalKind::Form(form));
    }

    fn confirm_run(&mut self, what: &'static str, action: fn(&Gh, u64) -> anyhow::Result<()>) {
        let Some(r) = self.run() else { return };
        let id = r.database_id;
        let text = format!(
            "{what}?\n{} #{} on {}\n{}",
            r.workflow_name, r.number, r.head_branch, r.display_title
        );
        self.confirm(what, text, move |app| {
            app.mutate(None, what, &[Section::Runs], move |gh| {
                action(&gh, id)?;
                Ok(format!("{what}: requested"))
            });
        });
    }

    fn prepare_dispatch(&mut self) {
        let Some(w) = self.workflow() else { return };
        let (id, name, path) = (w.id, w.name.clone(), w.path.clone());
        let branch = self.repo.default_branch.clone();
        self.then_open(
            move |gh| {
                let file = gh.file(&path, &branch)?;
                let inputs = workflow::parse_dispatch(&file.text).context("could not read the workflow")?;
                let branches = gh.branches()?;
                Ok((inputs, branches))
            },
            move |app, (inputs, branches)| match inputs {
                Some(inputs) => app.dispatch_form(id, &name, inputs, branches),
                None => app.error(
                    "Cannot start this workflow",
                    "It has no `workflow_dispatch` trigger. Press e to add one and open a pull request.",
                ),
            },
        );
    }

    fn dispatch_form(
        &mut self,
        id: u64,
        name: &str,
        inputs: Vec<DispatchInput>,
        branches: Vec<String>,
    ) {
        let mut fields = vec![
            Field::line("Branch or tag", &self.repo.default_branch)
                .hint("↑↓ completes; inputs are read from the default branch")
                .suggest(branches),
        ];
        for input in &inputs {
            let label = format!("{}{}", input.name, if input.required { " *" } else { "" });
            let field = match &input.kind {
                InputKind::Boolean => Field::toggle(&label, input.default == "true"),
                InputKind::Choice(options) => {
                    let mut options: Vec<&str> = options.iter().map(String::as_str).collect();
                    // Leaving an optional choice without default unset stays possible.
                    if input.default.is_empty() && !input.required {
                        options.insert(0, "");
                    }
                    Field::choice(&label, &options, &input.default)
                }
                _ => Field::line(&label, &input.default),
            };
            fields.push(field.hint(input.description.clone()));
        }
        let form = Form::new(
            format!("Run “{name}”"),
            "Start run",
            fields,
            move |app, v, modal| {
                let git_ref = v[0].trim().to_string();
                if git_ref.is_empty() {
                    app.form_error(modal, "A branch or tag is required");
                    return;
                }
                let mut values = Vec::new();
                for (input, value) in inputs.iter().zip(&v[1..]) {
                    if value.is_empty() {
                        if input.required {
                            app.form_error(modal, &format!("“{}” is required", input.name));
                            return;
                        }
                        continue;
                    }
                    if input.kind == InputKind::Number && value.trim().parse::<f64>().is_err() {
                        app.form_error(modal, &format!("“{}” must be a number", input.name));
                        return;
                    }
                    values.push((input.name.clone(), value.clone()));
                }
                app.mutate(Some(modal), "Starting run", &[Section::Runs], move |gh| {
                    gh.dispatch(id, &git_ref, &values)?;
                    Ok("Run requested; it appears under Action Runs shortly (r refreshes)".into())
                });
            },
        );
        self.open(ModalKind::Form(form));
    }

    pub fn set_files_ref(&mut self, branch: String) {
        self.files_ref = branch;
        self.tree = Default::default();
        self.file_rows.clear();
        let pane = &mut self.panes[Section::Files.index()];
        pane.selected = 0;
        pane.loaded = false;
        self.load(Section::Files);
    }

    fn branch_picker(&mut self) {
        if !self.staged.is_empty() {
            self.say(
                Tone::Bad,
                "Commit (C) or unstage (U) your edits before switching branch",
            );
            return;
        }
        self.then_open(
            |gh| gh.branches(),
            |app, branches| {
                let items = branches.iter().map(|b| PickItem::plain(b)).collect();
                let current = [app.files_ref.clone()];
                let picker = Picker::new(
                    "Browse branch",
                    items,
                    false,
                    &current,
                    |app, chosen, id| {
                        app.close(id);
                        if let Some(branch) = chosen.into_iter().next() {
                            app.set_files_ref(branch);
                        }
                    },
                );
                app.open(ModalKind::Picker(picker));
            },
        );
    }

    fn browse(&mut self) {
        let target = match self.section {
            Section::Issues => self.issue().map(|i| ("issue", i.number)),
            Section::Pulls => self.pull().map(|p| ("pr", p.number)),
            Section::Runs => self.run().map(|r| ("run", r.database_id)),
            Section::Workflows => self.workflow().map(|w| ("workflow", w.id)),
            Section::Roadmap => return self.browse_roadmap(),
            _ => None,
        };
        let Some((kind, id)) = target else { return };
        self.open_in_browser(kind, id);
    }

    pub fn open_in_browser(&mut self, kind: &'static str, id: u64) {
        self.say(Tone::Info, "Opening browser…");
        self.spawn(
            move |gh| gh.open_web(kind, id),
            |app, result| {
                if let Err(e) = result {
                    app.error("Could not open a browser", format!("{e:#}"));
                }
            },
        );
    }

    /// Enter on a list row.
    pub fn activate(&mut self) {
        if self.section == Section::Roadmap && self.focus != Focus::Detail && self.toggle_area(None)
        {
            return;
        }
        if self.section == Section::Files
            && let Some(row) = self.file_row().cloned()
        {
            if row.is_dir {
                self.toggle_dir(&row.path);
                return;
            }
            if self.focus == Focus::Detail {
                self.edit_file(&row.path);
                return;
            }
        }
        if self.focus == Focus::Detail {
            self.open_menu();
        } else {
            self.focus = Focus::Detail;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_only_what_changed() {
        let list = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(changes(&list("a b"), &list("b c")), (list("c"), list("a")));
    }
}
