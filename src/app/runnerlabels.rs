//! Changing the custom labels of self-hosted runners: of one runner with `L`, of
//! several marked runners at once, or by copying the labels of one runner to the
//! marked ones.
//!
//! A change is planned from what is known, shown, and written only after the
//! user agrees whenever it touches several runners or removes a label. Writes
//! are sent one runner at a time and never repeated; the runners are read again
//! afterwards.

use std::collections::BTreeSet;

use crate::gh::Runner;
use crate::gh::runnerlabels::{LabelWriter, explain_write_refusal, refused};
use crate::gh::runners::RunnerLabel;
use crate::gh::throttle::LIMITER;
use crate::modal::{Field, Form, ModalKind, PickItem, Picker};

use super::commands::Cmd;
use super::preferences::over_budget;
use super::{App, Section, Tone};

/// The label commands of the Runners section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelCmd {
    /// Labels of the runner under the cursor.
    Edit,
    Mark,
    UnmarkAll,
    AddToMarked,
    RemoveFromMarked,
    ClearMarked,
    CopyToMarked,
}

/// What the Runners section remembers about label changes.
#[derive(Debug, Default)]
pub struct LabelState {
    /// Runners chosen for a bulk change, by id.
    pub marked: BTreeSet<u64>,
    /// Why labels cannot be changed, once GitHub has refused a change.
    pub refused: Option<String>,
}

const STRANDED: &str = "Workflows choose runners by label (runs-on). A job that asks for a \
                        removed label waits in the queue until a runner with that label is online.";

const REPLACE: &str = "replace: remove their other custom labels";
const ADD: &str = "add: keep their other labels";

/// The planned change of one runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub runner: u64,
    pub name: String,
    pub add: Vec<String>,
    pub remove: Vec<String>,
    /// Remove every custom label with one call; `remove` then lists them.
    pub clear: bool,
}

impl Change {
    fn new(r: &Runner, add: Vec<String>, remove: Vec<String>) -> Change {
        Change {
            runner: r.id,
            name: r.name.clone(),
            add,
            remove,
            clear: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    /// How many calls the change takes.
    pub fn calls(&self) -> usize {
        let removing = if self.clear {
            usize::from(!self.remove.is_empty())
        } else {
            self.remove.len()
        };
        usize::from(!self.add.is_empty()) + removing
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.add.is_empty() {
            parts.push(format!("+ {}", self.add.join(", ")));
        }
        if !self.remove.is_empty() {
            parts.push(format!("− {}", self.remove.join(", ")));
        }
        if parts.is_empty() {
            "no change".into()
        } else {
            parts.join("   ")
        }
    }
}

/// The custom labels of a runner, the only ones that can be changed. A label
/// whose type is missing or unknown is treated as read-only, never removed.
pub fn custom(labels: &[RunnerLabel]) -> Vec<String> {
    labels
        .iter()
        .filter(|l| l.kind == "custom" && !l.name.is_empty())
        .map(|l| l.name.clone())
        .collect()
}

fn read_only(labels: &[RunnerLabel]) -> Vec<String> {
    labels
        .iter()
        .filter(|l| l.kind != "custom")
        .map(|l| l.name.clone())
        .collect()
}

/// Whether the runner has a label of this name; GitHub ignores case.
fn has(r: &Runner, name: &str) -> bool {
    r.labels.iter().any(|l| l.name.eq_ignore_ascii_case(name))
}

fn contains(names: &[String], name: &str) -> bool {
    names.iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// The change from the custom labels `before` to the chosen `after`.
pub fn edit_plan(r: &Runner, before: &[String], after: &[String]) -> Change {
    let add = after.iter().filter(|n| !contains(before, n)).cloned();
    let remove = before.iter().filter(|n| !contains(after, n)).cloned();
    Change::new(r, add.collect(), remove.collect())
}

/// Adds `names` to each runner that lacks them.
pub fn add_plan(targets: &[&Runner], names: &[String]) -> Vec<Change> {
    let plan = |r: &&Runner| {
        let add = names.iter().filter(|n| !has(r, n)).cloned().collect();
        Change::new(r, add, Vec::new())
    };
    targets.iter().map(plan).collect()
}

/// Removes those of `names` that each runner has as custom labels.
pub fn remove_plan(targets: &[&Runner], names: &[String]) -> Vec<Change> {
    let plan = |r: &&Runner| {
        let remove = custom(&r.labels)
            .into_iter()
            .filter(|n| contains(names, n))
            .collect();
        Change::new(r, Vec::new(), remove)
    };
    targets.iter().map(plan).collect()
}

/// Removes all custom labels of each runner.
pub fn clear_plan(targets: &[&Runner]) -> Vec<Change> {
    let plan = |r: &&Runner| Change {
        clear: true,
        ..Change::new(r, Vec::new(), custom(&r.labels))
    };
    targets.iter().map(plan).collect()
}

/// Gives each runner the custom labels of a template. `replace` also removes
/// the custom labels that are not in it.
pub fn template_plan(template: &[String], targets: &[&Runner], replace: bool) -> Vec<Change> {
    let plan = |r: &&Runner| {
        let add = template.iter().filter(|n| !has(r, n)).cloned().collect();
        let remove = if replace {
            let other = custom(&r.labels).into_iter();
            other.filter(|n| !contains(template, n)).collect()
        } else {
            Vec::new()
        };
        Change::new(r, add, remove)
    };
    targets.iter().map(plan).collect()
}

/// What happened to one runner.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub name: String,
    pub done: Vec<String>,
    pub error: Option<String>,
    /// Why nothing was sent for this runner.
    pub skipped: Option<String>,
}

impl Outcome {
    fn ok(&self) -> bool {
        self.error.is_none() && self.skipped.is_none()
    }
}

/// One call of a runner's change.
enum Step<'a> {
    Add(&'a [String]),
    Remove(&'a str),
    /// Removes all custom labels, which are these.
    Clear(&'a [String]),
}

impl Step<'_> {
    /// Sends the call; says what it did.
    fn send(&self, w: &impl LabelWriter, runner: u64) -> anyhow::Result<String> {
        match self {
            Step::Add(names) => w
                .add(runner, names)
                .map(|()| format!("added {}", names.join(", "))),
            Step::Remove(name) => w.remove(runner, name).map(|()| format!("removed {name}")),
            Step::Clear(names) => w
                .clear(runner)
                .map(|()| format!("removed {}", names.join(", "))),
        }
    }
}

/// Sends the plan, one runner at a time. A failed call ends that runner's
/// change and is not repeated. A refusal or rate limit, or `stop` saying the
/// call budget is used up, leaves the remaining runners untouched.
pub fn apply(
    w: &impl LabelWriter,
    plan: &[Change],
    stop: impl Fn() -> Option<String>,
) -> Vec<Outcome> {
    let mut halt: Option<String> = None;
    let mut out = Vec::new();
    for c in plan {
        let mut o = Outcome {
            name: c.name.clone(),
            ..Default::default()
        };
        if c.is_empty() {
            o.done.push("no change".into());
            out.push(o);
            continue;
        }
        if halt.is_none() {
            halt = stop();
        }
        if let Some(why) = &halt {
            o.skipped = Some(why.clone());
            out.push(o);
            continue;
        }
        // Add first: until the old labels go, the runner still takes their jobs.
        let mut calls: Vec<Step> = Vec::new();
        if !c.add.is_empty() {
            calls.push(Step::Add(&c.add));
        }
        if c.clear && !c.remove.is_empty() {
            calls.push(Step::Clear(&c.remove));
        } else if !c.clear {
            calls.extend(c.remove.iter().map(|n| Step::Remove(n)));
        }
        for step in calls {
            match step.send(w, c.runner) {
                Ok(what) => o.done.push(what),
                Err(e) => {
                    let text = format!("{e:#}");
                    if refused(&text) {
                        halt = Some("not sent: GitHub refused the change of another runner".into());
                    } else if text.to_lowercase().contains("rate limit") {
                        halt = Some("not sent: GitHub reported a rate limit".into());
                    }
                    o.error = Some(explain_write_refusal(&text));
                    break;
                }
            }
        }
        out.push(o);
    }
    out
}

/// The result of each runner, as text, and whether all went well. Failed and
/// skipped runners come first, so that a long report shows them at once.
pub fn report(outcomes: &[Outcome]) -> (String, bool) {
    let mut lines = Vec::new();
    let mut order: Vec<&Outcome> = outcomes.iter().collect();
    order.sort_by_key(|o| (o.error.is_none(), o.skipped.is_none()));
    let ok = outcomes.iter().all(Outcome::ok);
    if !ok {
        lines.push("Nothing is retried. The runners have been read again.".into());
        lines.push(String::new());
    }
    for o in order {
        let done = o.done.join("; ");
        lines.push(match (&o.error, &o.skipped) {
            (Some(e), _) if done.is_empty() => format!("✗ {}: failed: {e}", o.name),
            (Some(e), _) => format!("✗ {}: {done}; then failed: {e}", o.name),
            (None, Some(why)) => format!("– {}: {why}", o.name),
            (None, None) => format!("✓ {}: {done}", o.name),
        });
    }
    (lines.join("\n"), ok)
}

/// The confirmation text: the runners grouped by their change.
pub fn describe(plan: &[Change]) -> String {
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for c in plan {
        let summary = c.summary();
        match groups.iter_mut().find(|g| g.0 == summary) {
            Some(g) => g.1.push(&c.name),
            None => groups.push((summary, vec![&c.name])),
        }
    }
    let mut text = format!("Labels of {} runner(s), + added, − removed:\n", plan.len());
    for (summary, names) in groups {
        text.push_str(&format!("\n{summary}\n    {}\n", names.join(", ")));
    }
    if plan.iter().any(|c| !c.remove.is_empty()) {
        text.push_str(&format!("\n{STRANDED}\n"));
    }
    let calls: usize = plan.iter().map(Change::calls).sum();
    text.push_str(&format!(
        "\nThis sends {calls} call(s) to GitHub. Write now?"
    ));
    text
}

/// All custom label names in use, sorted, without repeats.
fn known(runners: &[&Runner]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for r in runners {
        for n in custom(&r.labels) {
            if !contains(&names, &n) {
                names.push(n);
            }
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    names
}

impl App {
    /// The marked runners that the list shows, in list order. A marked runner
    /// that the state filter or `/` hides, or that is gone, is left out of every
    /// change: only what can be seen is changed.
    pub fn marked_runners(&self) -> Vec<&Runner> {
        let marked = &self.runner_labels.marked;
        self.visible(Section::Runners)
            .into_iter()
            .map(|i| &self.runners[i])
            .filter(|r| marked.contains(&r.id))
            .collect()
    }

    /// Marked runners that are loaded but hidden by a filter.
    pub fn hidden_marks(&self) -> usize {
        let marked = &self.runner_labels.marked;
        let loaded = self.runners.iter().filter(|r| marked.contains(&r.id));
        loaded.count() - self.marked_runners().len()
    }

    pub(super) fn runner_label_commands(&self, list: &mut Vec<(char, &'static str, Cmd)>) {
        use LabelCmd::*;
        if self.runner().is_some() {
            list.extend([
                ('L', "Labels of this runner", Cmd::RunnerLabels(Edit)),
                (
                    'm',
                    "Mark or unmark for a bulk change",
                    Cmd::RunnerLabels(Mark),
                ),
            ]);
        }
        if !self.marked_runners().is_empty() {
            list.extend([
                (
                    '+',
                    "Add labels to the marked runners",
                    Cmd::RunnerLabels(AddToMarked),
                ),
                (
                    '-',
                    "Remove labels from the marked runners",
                    Cmd::RunnerLabels(RemoveFromMarked),
                ),
                (
                    'C',
                    "Remove all custom labels from the marked runners",
                    Cmd::RunnerLabels(ClearMarked),
                ),
                (
                    'T',
                    "Copy this runner's labels to the marked runners",
                    Cmd::RunnerLabels(CopyToMarked),
                ),
                ('U', "Unmark all runners", Cmd::RunnerLabels(UnmarkAll)),
            ]);
        }
    }

    pub(super) fn runner_label_command(&mut self, cmd: LabelCmd) {
        match cmd {
            LabelCmd::Mark => return self.toggle_mark(),
            LabelCmd::UnmarkAll => {
                self.runner_labels.marked.clear();
                return;
            }
            _ => {}
        }
        if let Some(why) = self.runner_labels.refused.clone() {
            self.error("Runner labels are read-only", why);
            return;
        }
        match cmd {
            LabelCmd::Edit => self.edit_runner_labels(),
            LabelCmd::AddToMarked => self.add_to_marked(),
            LabelCmd::RemoveFromMarked => self.remove_from_marked(),
            LabelCmd::ClearMarked => {
                let plan = clear_plan(&self.marked_runners());
                self.confirm_plan("Remove all custom labels", plan);
            }
            LabelCmd::CopyToMarked => self.copy_form(),
            LabelCmd::Mark | LabelCmd::UnmarkAll => {}
        }
    }

    fn toggle_mark(&mut self) {
        let Some(id) = self.runner().map(|r| r.id) else {
            return;
        };
        if !self.runner_labels.marked.remove(&id) {
            self.runner_labels.marked.insert(id);
        }
        // The list cursor moves whichever pane has focus, so that `m m m` marks
        // three runners and does not toggle one.
        self.select(1);
    }

    /// Reads the runner's labels afresh, then offers them in a picker.
    fn edit_runner_labels(&mut self) {
        let Some(r) = self.runner() else { return };
        let id = r.id;
        self.then_open(
            move |gh| {
                gh.runner_labels(id)
                    .map_err(|e| anyhow::anyhow!(explain_write_refusal(&format!("{e:#}"))))
            },
            move |app, labels| app.open_runner_labels(id, labels),
        );
    }

    /// The picker of runner `id`, whose labels are `labels` as just read.
    pub(super) fn open_runner_labels(&mut self, id: u64, labels: Vec<RunnerLabel>) {
        let Some(r) = self.runners.iter_mut().find(|r| r.id == id) else {
            return;
        };
        r.labels = labels;
        let r = r.clone();
        let locked = read_only(&r.labels);
        let before = custom(&r.labels);
        // This runner's own spelling comes first, so that a label another runner
        // writes in other case is not shown unchecked (and then removed).
        let mut names = locked.clone();
        names.extend(before.iter().cloned());
        for n in known(&self.runners.iter().collect::<Vec<_>>()) {
            if !contains(&names, &n) {
                names.push(n);
            }
        }
        let fixed = locked.clone();
        let items = names.iter().map(|n| PickItem::plain(n)).collect();
        let title = format!("Labels of runner {}", r.name);
        let current = before.clone();
        let picker = Picker::new(title, items, true, &current, move |app, chosen, modal| {
            let chosen: Vec<String> = chosen
                .into_iter()
                .filter(|n| !contains(&locked, n))
                .collect();
            let change = edit_plan(&r, &before, &chosen);
            app.close(modal);
            if change.is_empty() {
                app.say(Tone::Info, "No change");
            } else if change.remove.is_empty() {
                app.send_plan(vec![change]);
            } else {
                app.confirm_plan("Change runner labels", vec![change]);
            }
        });
        self.open(ModalKind::Picker(picker.lock(&fixed).allow_new()));
    }

    fn add_to_marked(&mut self) {
        let names = known(&self.runners.iter().collect::<Vec<_>>());
        let count = self.marked_runners().len();
        let items = names.iter().map(|n| PickItem::plain(n)).collect();
        let title = format!("Add labels to {count} marked runner(s)");
        let picker = Picker::new(title, items, true, &[], |app, chosen, modal| {
            app.close(modal);
            if chosen.is_empty() {
                app.say(Tone::Info, "No label chosen");
                return;
            }
            let plan = add_plan(&app.marked_runners(), &chosen);
            app.confirm_plan("Add runner labels", plan);
        });
        self.open(ModalKind::Picker(picker.allow_new()));
    }

    fn remove_from_marked(&mut self) {
        let marked = self.marked_runners();
        let names = known(&marked);
        if names.is_empty() {
            self.say(Tone::Info, "The marked runners have no custom labels");
            return;
        }
        let items = names.iter().map(|n| PickItem::plain(n)).collect();
        let title = format!("Remove labels from {} marked runner(s)", marked.len());
        let picker = Picker::new(title, items, true, &[], |app, chosen, modal| {
            app.close(modal);
            if chosen.is_empty() {
                app.say(Tone::Info, "No label chosen");
                return;
            }
            let plan = remove_plan(&app.marked_runners(), &chosen);
            app.confirm_plan("Remove runner labels", plan);
        });
        self.open(ModalKind::Picker(picker));
    }

    /// Asks how to copy the labels of the runner under the cursor to the marked ones.
    fn copy_form(&mut self) {
        let Some(source) = self.runner().cloned() else {
            return;
        };
        let targets = self.marked_runners().len()
            - usize::from(self.runner_labels.marked.contains(&source.id));
        if targets == 0 {
            self.say(
                Tone::Info,
                "Mark the runners to copy to with m; the runner under the cursor is the source",
            );
            return;
        }
        let template = custom(&source.labels);
        let shown = if template.is_empty() {
            "none".to_string()
        } else {
            template.join(", ")
        };
        let field = Field::choice("Mode", &[ADD, REPLACE], ADD)
            .hint(format!("Custom labels of {}: {shown}", source.name));
        let title = format!("Copy the labels of {} to {targets} runner(s)", source.name);
        let form = Form::new(title, "Review", vec![field], move |app, values, modal| {
            app.close(modal);
            let replace = values[0] == REPLACE;
            let targets: Vec<&Runner> = app
                .marked_runners()
                .into_iter()
                .filter(|r| r.id != source.id)
                .collect();
            let plan = template_plan(&template, &targets, replace);
            let title = if replace {
                "Replace runner labels"
            } else {
                "Add runner labels"
            };
            app.confirm_plan(title, plan);
        });
        self.open(ModalKind::Form(form));
    }

    /// Why `calls` more calls may not be made now, if that is so.
    fn cannot_send(&self, calls: usize) -> Option<String> {
        if self
            .backed_off
            .is_some_and(|until| std::time::Instant::now() < until)
        {
            return Some("GitHub reported a rate limit; try again in a few minutes.".into());
        }
        let budget = self.settings.hourly_calls;
        let used = LIMITER.calls_last_hour();
        (budget > 0 && used + calls > budget).then(|| {
            format!(
                "This change needs {calls} call(s), but only {} of the hourly budget of \
                 {budget} gh calls are left. Raise the budget under , settings, or wait.",
                budget.saturating_sub(used)
            )
        })
    }

    /// Shows the plan and sends it only if the user agrees.
    fn confirm_plan(&mut self, title: &str, plan: Vec<Change>) {
        if plan.iter().all(Change::is_empty) {
            self.say(Tone::Info, "Nothing to change");
            return;
        }
        let calls = plan.iter().map(Change::calls).sum();
        if let Some(why) = self.cannot_send(calls) {
            self.error("Not sent", why);
            return;
        }
        let text = describe(&plan);
        self.confirm(title, text, move |app| app.send_plan(plan.clone()));
    }

    /// Writes the plan, then shows the result of each runner and reads them again.
    fn send_plan(&mut self, plan: Vec<Change>) {
        let calls = plan.iter().map(Change::calls).sum();
        if let Some(why) = self.cannot_send(calls) {
            self.error("Not sent", why);
            return;
        }
        let single = plan.len() == 1;
        let budget = self.settings.hourly_calls;
        self.say(Tone::Info, "Changing runner labels…");
        self.spawn(
            move |gh| {
                Ok(apply(&gh, &plan, || {
                    over_budget(budget).map(|b| format!("not sent: {b}"))
                }))
            },
            move |app, outcomes: anyhow::Result<Vec<Outcome>>| {
                let outcomes = outcomes.unwrap_or_default();
                app.finish(&outcomes, single);
            },
        );
    }

    fn finish(&mut self, outcomes: &[Outcome], single: bool) {
        for e in outcomes.iter().filter_map(|o| o.error.as_deref()) {
            self.note_failure(e);
            if refused(e) {
                self.runner_labels.refused = Some(e.to_string());
            }
        }
        let (text, ok) = report(outcomes);
        if ok && single {
            self.say(
                Tone::Good,
                format!("Updated labels of {}", outcomes[0].name),
            );
        } else if ok {
            self.say(Tone::Good, "Runner labels updated");
            self.open(ModalKind::Message {
                title: "Runner labels".into(),
                text,
                error: false,
                scroll: 0,
            });
        } else {
            self.say(Tone::Bad, "Some runner labels were not changed");
            self.error("Runner labels", text);
        }
        self.after_change(&[Section::Runners]);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use anyhow::{Result, bail};
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use super::*;

    fn label(name: &str, kind: &str) -> RunnerLabel {
        RunnerLabel {
            name: name.into(),
            kind: kind.into(),
        }
    }

    fn runner(id: u64, custom: &[&str]) -> Runner {
        let mut labels = vec![
            label("self-hosted", "read-only"),
            label("Linux", "read-only"),
        ];
        labels.extend(custom.iter().map(|n| label(n, "custom")));
        Runner {
            id,
            name: format!("runner-{id}"),
            status: "online".into(),
            labels,
            ..Default::default()
        }
    }

    /// Records each call and fails those for the runners in `failing`.
    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<String>>,
        failing: Vec<(u64, &'static str)>,
    }

    impl Fake {
        fn call(&self, runner: u64, text: String) -> Result<()> {
            self.calls.borrow_mut().push(text);
            match self.failing.iter().find(|f| f.0 == runner) {
                Some((_, why)) => bail!("{why}"),
                None => Ok(()),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl LabelWriter for Fake {
        fn add(&self, runner: u64, names: &[String]) -> Result<()> {
            self.call(runner, format!("POST {runner} {}", names.join(",")))
        }
        fn remove(&self, runner: u64, name: &str) -> Result<()> {
            self.call(runner, format!("DELETE {runner} {name}"))
        }
        fn clear(&self, runner: u64) -> Result<()> {
            self.call(runner, format!("DELETE {runner} all"))
        }
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn send(fake: &Fake, plan: &[Change]) -> Vec<Outcome> {
        apply(fake, plan, || None)
    }

    #[test]
    fn one_runner_gets_only_the_changes() {
        let r = runner(1, &["gpu", "old"]);
        let before = custom(&r.labels);
        let change = edit_plan(&r, &before, &names(&["gpu", "big"]));
        assert_eq!(
            (change.add.clone(), change.remove.clone()),
            (names(&["big"]), names(&["old"]))
        );
        let fake = Fake::default();
        let out = send(&fake, &[change]);
        assert_eq!(fake.calls(), ["POST 1 big", "DELETE 1 old"]);
        assert_eq!(out[0].done, ["added big", "removed old"]);
        assert!(report(&out).1);
    }

    #[test]
    fn adding_skips_labels_a_runner_has() {
        let (a, b) = (runner(1, &["gpu"]), runner(2, &[]));
        let plan = add_plan(&[&a, &b], &names(&["GPU", "big"]));
        assert_eq!(plan[0].add, names(&["big"]));
        assert_eq!(plan[1].add, names(&["GPU", "big"]));
        let fake = Fake::default();
        send(&fake, &plan);
        assert_eq!(fake.calls(), ["POST 1 big", "POST 2 GPU,big"]);
    }

    #[test]
    fn bulk_remove_touches_only_runners_with_the_label() {
        let (a, b, c) = (
            runner(1, &["gpu", "big"]),
            runner(2, &["big"]),
            runner(3, &[]),
        );
        let plan = remove_plan(&[&a, &b, &c], &names(&["gpu", "big"]));
        let fake = Fake::default();
        let out = send(&fake, &plan);
        assert_eq!(
            fake.calls(),
            ["DELETE 1 gpu", "DELETE 1 big", "DELETE 2 big"]
        );
        assert_eq!(out[2].done, ["no change"]);
        assert!(describe(&plan).contains("runs-on"));
    }

    #[test]
    fn clearing_uses_one_call_and_keeps_read_only_labels() {
        let (a, b) = (runner(1, &["gpu", "big"]), runner(2, &[]));
        let plan = clear_plan(&[&a, &b]);
        assert_eq!(plan[0].remove, names(&["gpu", "big"]));
        assert_eq!((plan[0].calls(), plan[1].calls()), (1, 0));
        let fake = Fake::default();
        send(&fake, &plan);
        assert_eq!(fake.calls(), ["DELETE 1 all"]);
        assert!(!describe(&plan).contains("self-hosted"));
    }

    #[test]
    fn a_template_in_add_mode_keeps_other_labels() {
        let source = runner(1, &["gpu", "big"]);
        let target = runner(2, &["old", "gpu"]);
        let plan = template_plan(&custom(&source.labels), &[&target], false);
        assert_eq!(plan[0].add, names(&["big"]));
        assert!(plan[0].remove.is_empty());
        let fake = Fake::default();
        send(&fake, &plan);
        assert_eq!(fake.calls(), ["POST 2 big"]);
    }

    #[test]
    fn a_template_in_replace_mode_removes_other_custom_labels() {
        let source = runner(1, &["gpu", "big"]);
        let target = runner(2, &["old", "gpu"]);
        let plan = template_plan(&custom(&source.labels), &[&target], true);
        assert_eq!(
            (plan[0].add.clone(), plan[0].remove.clone()),
            (names(&["big"]), names(&["old"]))
        );
        let fake = Fake::default();
        send(&fake, &plan);
        // The new label is added before the old one goes.
        assert_eq!(fake.calls(), ["POST 2 big", "DELETE 2 old"]);
    }

    #[test]
    fn read_only_labels_are_never_removed() {
        let r = runner(1, &["gpu"]);
        assert_eq!(custom(&r.labels), names(&["gpu"]));
        // Even a template naming none of them leaves them alone.
        let plan = template_plan(&[], &[&r], true);
        assert_eq!(plan[0].remove, names(&["gpu"]));
        let plan = remove_plan(&[&r], &names(&["self-hosted", "Linux"]));
        assert!(plan[0].is_empty());
        // A label a runner has from GitHub is not added again as a custom one.
        assert!(add_plan(&[&r], &names(&["linux"]))[0].is_empty());
    }

    #[test]
    fn a_partial_failure_is_reported_per_runner_and_not_retried() {
        let runners: Vec<Runner> = (1..=3).map(|i| runner(i, &["old"])).collect();
        let targets: Vec<&Runner> = runners.iter().collect();
        let plan = template_plan(&names(&["new"]), &targets, true);
        let fake = Fake {
            failing: vec![(2, "HTTP 422: Validation Failed")],
            ..Default::default()
        };
        let out = send(&fake, &plan);
        assert_eq!(
            fake.calls(),
            [
                "POST 1 new",
                "DELETE 1 old",
                "POST 2 new",
                "POST 3 new",
                "DELETE 3 old"
            ]
        );
        assert!(out[0].ok() && out[2].ok());
        assert!(out[1].error.as_deref().unwrap().contains("422"));
        let (text, ok) = report(&out);
        assert!(!ok);
        assert!(text.contains("✗ runner-2: failed: HTTP 422"));
        assert!(text.contains("✓ runner-3: added new; removed old"));
        // The failure is listed before the runners that went well.
        assert!(text.find("✗ runner-2").unwrap() < text.find("✓ runner-1").unwrap());
    }

    #[test]
    fn no_access_stops_the_change_and_explains_why() {
        let runners: Vec<Runner> = (1..=3).map(|i| runner(i, &[])).collect();
        let targets: Vec<&Runner> = runners.iter().collect();
        let plan = add_plan(&targets, &names(&["gpu"]));
        let fake = Fake {
            failing: (1..=3)
                .map(|i| (i, "HTTP 403: Must have admin rights"))
                .collect(),
            ..Default::default()
        };
        let out = send(&fake, &plan);
        assert_eq!(fake.calls(), ["POST 1 gpu"]);
        assert!(
            out[0]
                .error
                .as_deref()
                .unwrap()
                .contains("needs admin access")
        );
        assert!(out[1].skipped.as_deref().unwrap().contains("refused"));

        // The section then stays read-only and says why.
        let mut app = app();
        app.finish(&out, false);
        assert!(app.runner_labels.refused.is_some());
        app.modals.clear();
        // `finish` asked for the runners again; `L` asks for nothing more.
        let busy = app.busy;
        press(&mut app, KeyCode::Char('L'));
        assert_eq!(app.busy, busy);
        match &app.modals.last().unwrap().kind {
            ModalKind::Message { text, error, .. } => {
                assert!(*error && text.contains("needs admin access"))
            }
            _ => panic!("expected the reason"),
        }
    }

    #[test]
    fn a_used_up_budget_sends_nothing_more() {
        let plan = add_plan(&[&runner(1, &[]), &runner(2, &[])], &names(&["gpu"]));
        let fake = Fake::default();
        let out = apply(&fake, &plan, || Some("not sent: budget used up".into()));
        assert!(fake.calls().is_empty());
        assert!(out.iter().all(|o| o.skipped.is_some()));
    }

    // ----- in the app, with no call to GitHub -----

    fn app() -> App {
        let mut app = crate::tests::app();
        app.runners = vec![runner(1, &["gpu"]), runner(2, &["old"]), runner(3, &[])];
        app.section = Section::Runners;
        app.panes[Section::Runners.index()].loaded = true;
        app
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn confirm_text(app: &App) -> String {
        match &app.modals.last().expect("a dialog").kind {
            ModalKind::Confirm { text, .. } => text.clone(),
            _ => panic!("expected a confirmation"),
        }
    }

    #[test]
    fn marks_move_down_and_offer_the_bulk_commands() {
        let mut app = app();
        let bulk = |app: &App| app.commands().iter().any(|c| c.0 == '+');
        assert!(!bulk(&app));
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('m'));
        assert_eq!(app.runner().map(|r| r.id), Some(3));
        assert_eq!(app.runner_labels.marked, BTreeSet::from([1, 2]));
        assert!(bulk(&app));
        press(&mut app, KeyCode::Char('U'));
        assert!(app.runner_labels.marked.is_empty());
    }

    #[test]
    fn no_bulk_write_before_yes() {
        let mut app = app();
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('-'));
        // Choose `old` in the picker and apply.
        typed(&mut app, "old");
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Enter);
        let text = confirm_text(&app);
        assert!(text.contains("− old\n    runner-2"), "{text}");
        assert!(text.contains("no change\n    runner-1"), "{text}");
        assert!(text.contains("runs-on"));
        assert_eq!(app.busy, 0);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('n'));
        assert!(app.modals.is_empty());
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn a_replace_from_a_template_asks_first() {
        let mut app = app();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Home);
        assert_eq!(app.runner().map(|r| r.id), Some(1));
        press(&mut app, KeyCode::Char('T'));
        // Choose replace, then review.
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Enter);
        let submit = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        app.handle(Event::Key(submit));
        let text = confirm_text(&app);
        assert!(text.contains("+ gpu   − old\n    runner-2"), "{text}");
        assert!(text.contains("+ gpu\n    runner-3"), "{text}");
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn the_picker_locks_read_only_labels_and_takes_new_names() {
        let mut app = app();
        let fresh = vec![label("self-hosted", "read-only"), label("gpu", "custom")];
        app.open_runner_labels(1, fresh);
        let ModalKind::Picker(p) = &app.modals.last().unwrap().kind else {
            panic!("expected the picker");
        };
        let locked: Vec<&str> = p
            .locked
            .iter()
            .map(|&i| p.items[i].value.as_str())
            .collect();
        assert_eq!(locked, ["self-hosted"]);
        // Space on a locked label does nothing.
        press(&mut app, KeyCode::Char(' '));
        typed(&mut app, "big");
        press(&mut app, KeyCode::Enter);
        let ModalKind::Picker(p) = &app.modals.last().unwrap().kind else {
            panic!("the picker should stay open");
        };
        let checked: Vec<&str> = p
            .checked
            .iter()
            .map(|&i| p.items[i].value.as_str())
            .collect();
        assert_eq!(checked, ["self-hosted", "gpu", "big"]);
    }

    #[test]
    fn a_label_of_unknown_type_is_never_removed() {
        let mut r = runner(1, &["gpu"]);
        r.labels.push(label("odd", ""));
        assert_eq!(custom(&r.labels), names(&["gpu"]));
        assert!(clear_plan(&[&r])[0].remove == names(&["gpu"]));
        assert!(template_plan(&[], &[&r], true)[0].remove == names(&["gpu"]));
    }

    #[test]
    fn a_dot_label_is_not_sent_as_a_path() {
        let gh = crate::gh::Gh::fake("/nonexistent/gh-must-not-run");
        for name in ["", ".", ".."] {
            let e = gh.remove(7, name).unwrap_err().to_string();
            assert!(e.contains("cannot be removed"), "{e}");
        }
    }

    #[test]
    fn a_label_in_other_case_stays_checked() {
        let mut app = app();
        app.runners = vec![runner(1, &["GPU"]), runner(2, &["gpu"])];
        let fresh = app.runners[1].labels.clone();
        app.open_runner_labels(2, fresh);
        let ModalKind::Picker(p) = &app.modals.last().unwrap().kind else {
            panic!("expected the picker");
        };
        let values: Vec<&str> = p.items.iter().map(|i| i.value.as_str()).collect();
        assert_eq!(values, ["self-hosted", "Linux", "gpu"]);
        assert!(p.checked.contains(&2));
        // Applying unchanged sends nothing and asks nothing.
        press(&mut app, KeyCode::Enter);
        assert!(app.modals.is_empty());
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn marking_moves_down_the_list_from_the_reading_pane() {
        let mut app = app();
        app.focus = crate::app::Focus::Detail;
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('m'));
        assert_eq!(app.runner_labels.marked, BTreeSet::from([1, 2]));
    }

    #[test]
    fn hidden_marks_are_left_out() {
        let mut app = app();
        app.runners[2].status = "offline".into();
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('m'));
        press(&mut app, KeyCode::Char('m'));
        assert_eq!(app.marked_runners().len(), 3);
        // Only online runners are shown now: runner 3 keeps its mark but is not changed.
        press(&mut app, KeyCode::Char('f'));
        let ids: Vec<u64> = app.marked_runners().iter().map(|r| r.id).collect();
        assert_eq!(ids, [1, 2]);
        assert_eq!(app.hidden_marks(), 1);
        press(&mut app, KeyCode::Char('C'));
        let text = confirm_text(&app);
        assert!(text.contains("Labels of 2 runner(s)"), "{text}");
        assert!(!text.contains("runner-3"), "{text}");
        // A runner that is gone is left out as well.
        app.runners.remove(1);
        assert_eq!(app.marked_runners().len(), 1);
    }

    #[test]
    fn a_long_confirmation_scrolls_and_waits_until_read() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = app();
        app.runners = (1..=40).map(|i| runner(i, &[&format!("l{i}")])).collect();
        for _ in 0..40 {
            press(&mut app, KeyCode::Char('m'));
        }
        press(&mut app, KeyCode::Char('C'));
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let screen = |t: &Terminal<TestBackend>| -> String {
            t.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect()
        };
        terminal.draw(|f| crate::ui::draw(f, &mut app, 0)).unwrap();
        let first = screen(&terminal);
        assert!(first.contains("more line(s)"), "{first}");
        assert!(first.contains(" y ") && first.contains(" no"));
        // `y` writes nothing while lines are unseen.
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.busy, 0);
        assert!(matches!(
            app.modals.last().map(|m| &m.kind),
            Some(ModalKind::Confirm { .. })
        ));
        // Scrolling down shows the last runner and the call count.
        for _ in 0..20 {
            press(&mut app, KeyCode::PageDown);
            terminal.draw(|f| crate::ui::draw(f, &mut app, 0)).unwrap();
        }
        let last = screen(&terminal);
        assert!(last.contains("40 call(s)"), "{last}");
        // Scrolling back up does not take the agreement away; `n` sends nothing.
        press(&mut app, KeyCode::Home);
        terminal.draw(|f| crate::ui::draw(f, &mut app, 0)).unwrap();
        let Some(ModalKind::Confirm { unseen, .. }) = app.modals.last().map(|m| &m.kind) else {
            panic!("expected the confirmation");
        };
        assert_eq!(*unseen, Some(0));
        press(&mut app, KeyCode::Char('n'));
        assert!(app.modals.is_empty());
        assert_eq!(app.busy, 0);
    }
}
