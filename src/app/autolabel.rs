//! Copies the priority label of an issue to the open pull requests that point at it
//! and have none. Runs on refresh when the setting is on; only ever adds a label.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};

use crate::gh::Gh;
use crate::gh::linked::{LOOKUP, OpenPull};
use crate::gh::pages::{Page, first_pages};
use crate::stats::{PAUSED, is_paused, priority_of};

use super::{App, Section, Tone};

/// Open pull requests read per pass, in pages of 100, most recently updated first.
const MOST_PAGES: usize = 5;

/// Words that link a pull request to an issue when followed by `#N`.
const KEYWORDS: &[&str] = &[
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved", "ref",
    "refs",
];

/// Issue numbers named as `Fixes #N`, `Closes: #N`, `Resolves #N` or `Refs #N`,
/// in order and without repeats.
pub fn references(body: &str) -> Vec<u64> {
    let lower = body.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let starts_word =
            b[i].is_ascii_alphabetic() && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        if !starts_word {
            i += 1;
            continue;
        }
        let end = i + b[i..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        if KEYWORDS.contains(&&lower[i..end]) {
            let mut j = end + usize::from(b.get(end) == Some(&b':'));
            while b.get(j).is_some_and(|c| *c == b' ' || *c == b'\t') {
                j += 1;
            }
            if b.get(j) == Some(&b'#') {
                let digits = b[j + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                let after = b.get(j + 1 + digits);
                if !after.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                    && let Ok(n) = lower[j + 1..j + 1 + digits].parse::<u64>()
                    && !found.contains(&n)
                {
                    found.push(n);
                }
            }
        }
        i = end;
    }
    found
}

/// The rank of a label: its priority, [`PAUSED`] for `P?`, or none.
fn rank_of(label: &str) -> Option<u8> {
    priority_of(label).or_else(|| is_paused(label).then_some(PAUSED))
}

/// A paused `P?` counts as a priority, so that no second one is added.
fn has_priority(labels: &[String]) -> bool {
    labels.iter().any(|l| rank_of(l).is_some())
}

/// A label to add to a pull request, and the issue it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labelling {
    pub pull: u64,
    pub label: String,
    pub issue: u64,
}

/// What each pull request without a priority should get: the highest priority
/// (lowest number) among its linked issues, the first such label on a tie. A
/// paused `P?` is copied only when no linked issue has a real priority.
fn plan(pulls: &[&OpenPull], known: &HashMap<u64, Vec<String>>) -> Vec<Labelling> {
    let mut jobs = Vec::new();
    for pull in pulls.iter().filter(|p| !has_priority(&p.labels)) {
        let mut linked: Vec<u64> = pull.closing.iter().map(|c| c.0).collect();
        linked.extend(references(&pull.body));
        let mut best: Option<(u8, &String, u64)> = None;
        for issue in linked.into_iter().filter(|&n| n != pull.number) {
            for label in known.get(&issue).into_iter().flatten() {
                if let Some(p) = rank_of(label)
                    && best.is_none_or(|b| p < b.0)
                {
                    best = Some((p, label, issue));
                }
            }
        }
        if let Some((_, label, issue)) = best {
            jobs.push(Labelling {
                pull: pull.number,
                label: label.clone(),
                issue,
            });
        }
    }
    jobs
}

/// What the pass needs from GitHub.
pub trait Remote {
    fn open_pulls(&self, after: Option<&str>) -> Result<Page<OpenPull>>;
    fn issue_labels(&self, numbers: &[u64]) -> Result<HashMap<u64, Vec<String>>>;
    fn add_label(&self, pull: u64, label: &str) -> Result<()>;
}

impl Remote for Gh {
    fn open_pulls(&self, after: Option<&str>) -> Result<Page<OpenPull>> {
        self.open_pulls_page(after)
    }

    fn issue_labels(&self, numbers: &[u64]) -> Result<HashMap<u64, Vec<String>>> {
        Gh::issue_labels(self, numbers)
    }

    fn add_label(&self, pull: u64, label: &str) -> Result<()> {
        // Adds to the labels already there; it never removes one.
        self.change_labels(pull, &[label.to_string()], &[])
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub done: Vec<Labelling>,
    pub failed: Vec<(Labelling, String)>,
    /// Why the pass ended early, if it did.
    pub stopped: Option<String>,
}

fn is_rate_limit(error: &str) -> bool {
    error.to_lowercase().contains("rate limit")
}

/// Reads what is needed and decides what to write. `room` says why no more calls
/// may be made, if that is so.
fn read(remote: &impl Remote, room: &impl Fn() -> Option<String>) -> Result<Vec<Labelling>> {
    let (all, _) = first_pages(MOST_PAGES, |after| match room() {
        Some(why) => bail!(why),
        None => remote.open_pulls(after),
    })?;
    let bare: Vec<&OpenPull> = all
        .items
        .iter()
        .filter(|p| !has_priority(&p.labels))
        .collect();
    let mut known: HashMap<u64, Vec<String>> = bare
        .iter()
        .flat_map(|p| p.closing.iter().cloned())
        .collect();
    // Issues named only in a body may not be loaded, or loaded with old labels.
    let mut wanted: Vec<u64> = bare
        .iter()
        .flat_map(|p| references(&p.body))
        .filter(|n| !known.contains_key(n))
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    for chunk in wanted.chunks(LOOKUP) {
        if let Some(why) = room() {
            bail!(why);
        }
        known.extend(remote.issue_labels(chunk)?);
    }
    Ok(plan(&bare, &known))
}

/// One pass. Writes listed in `skip` failed before and are not tried again.
pub fn pass(
    remote: &impl Remote,
    skip: &HashSet<(u64, String)>,
    room: impl Fn() -> Option<String>,
) -> Outcome {
    let mut out = Outcome::default();
    let jobs = match read(remote, &room) {
        Ok(jobs) => jobs,
        Err(e) => {
            out.stopped = Some(format!("{e:#}"));
            return out;
        }
    };
    for job in jobs {
        if skip.contains(&(job.pull, job.label.clone())) {
            continue;
        }
        if let Some(why) = room() {
            out.stopped = Some(why);
            break;
        }
        match remote.add_label(job.pull, &job.label) {
            Ok(()) => out.done.push(job),
            Err(e) => {
                let text = format!("{e:#}");
                let limited = is_rate_limit(&text);
                out.failed.push((job, text));
                if limited {
                    break;
                }
            }
        }
    }
    out
}

impl App {
    /// Starts a pass if the setting is on and automatic calls are allowed.
    pub fn auto_label(&mut self) {
        if !self.settings.auto_label || self.labelling || self.detached() {
            return;
        }
        if let Some(why) = self.auto_paused() {
            self.say(Tone::Info, format!("Auto labelling skipped: {why}"));
            return;
        }
        self.labelling = true;
        let skip = self.label_failures.clone();
        let budget = self.settings.hourly_calls;
        self.spawn(
            move |gh| {
                Ok(pass(&gh, &skip, move || {
                    super::preferences::over_budget(budget)
                }))
            },
            |app, result| {
                app.labelling = false;
                if let Ok(outcome) = result {
                    app.labelled(outcome);
                }
            },
        );
    }

    fn labelled(&mut self, outcome: Outcome) {
        let mut parts = Vec::new();
        if !outcome.done.is_empty() {
            let each: Vec<String> = (outcome.done.iter())
                .map(|j| format!("#{} {} (from #{})", j.pull, j.label, j.issue))
                .collect();
            parts.push(format!("Labelled {}", each.join(", ")));
        }
        let mut errors = Vec::new();
        for (job, error) in &outcome.failed {
            self.note_failure(error);
            // A rate limit passes; anything else would fail the same way again.
            if !is_rate_limit(error) {
                self.label_failures.insert((job.pull, job.label.clone()));
            }
            errors.push(format!("#{} {}: {error}", job.pull, job.label));
        }
        if !errors.is_empty() {
            parts.push(format!("could not label {}", errors.join("; ")));
        }
        if let Some(why) = &outcome.stopped {
            self.note_failure(why);
            parts.push(format!("auto labelling stopped: {why}"));
        }
        if parts.is_empty() {
            return;
        }
        let tone = if errors.is_empty() && outcome.stopped.is_none() {
            Tone::Good
        } else {
            Tone::Bad
        };
        self.say(tone, parts.join(" · "));
        if !errors.is_empty() {
            self.error(
                "Auto labelling failed",
                format!(
                    "These labels were not added and will not be tried again this session:\n\n{}",
                    errors.join("\n")
                ),
            );
        }
        if !outcome.done.is_empty() {
            self.after_change(&[Section::Pulls]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        pulls: Vec<OpenPull>,
        issues: HashMap<u64, Vec<String>>,
        asked: RefCell<Vec<u64>>,
        written: RefCell<Vec<(u64, String)>>,
        refuse: Option<&'static str>,
    }

    impl Remote for Fake {
        fn open_pulls(&self, _: Option<&str>) -> Result<Page<OpenPull>> {
            Ok(Page {
                items: self.pulls.clone(),
                next: None,
            })
        }

        fn issue_labels(&self, numbers: &[u64]) -> Result<HashMap<u64, Vec<String>>> {
            self.asked.borrow_mut().extend(numbers);
            Ok(numbers
                .iter()
                .filter_map(|n| Some((*n, self.issues.get(n)?.clone())))
                .collect())
        }

        fn add_label(&self, pull: u64, label: &str) -> Result<()> {
            if let Some(e) = self.refuse {
                bail!(e);
            }
            self.written.borrow_mut().push((pull, label.into()));
            Ok(())
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn pull(number: u64, labels: &[&str], body: &str) -> OpenPull {
        OpenPull {
            number,
            body: body.into(),
            labels: strings(labels),
            closing: Vec::new(),
        }
    }

    fn fake(pulls: Vec<OpenPull>, issues: &[(u64, &[&str])]) -> Fake {
        Fake {
            pulls,
            issues: issues.iter().map(|(n, l)| (*n, strings(l))).collect(),
            ..Default::default()
        }
    }

    fn run(fake: &Fake) -> Outcome {
        pass(fake, &HashSet::new(), || None)
    }

    fn written(fake: &Fake) -> Vec<(u64, String)> {
        fake.written.borrow().clone()
    }

    #[test]
    fn reads_linking_keywords() {
        let body = "Fixes #12, closes: #3 and refs #12.\nRESOLVES #7\nSee #8, prefix#9, \
                    fixes #10a, fixes other/repo#11, unfixes #13, Fixed  #14";
        assert_eq!(references(body), [12, 3, 7, 14]);
        assert!(references("").is_empty());
    }

    #[test]
    fn one_linked_issue_gives_its_priority() {
        let f = fake(
            vec![pull(10, &["bug"], "Fixes #1")],
            &[(1, &["bug", "priority: p2"])],
        );
        let out = run(&f);
        assert_eq!(written(&f), [(10, "priority: p2".into())]);
        assert_eq!((out.done[0].issue, out.stopped), (1, None));
    }

    #[test]
    fn several_linked_issues_give_the_highest_priority() {
        let mut p = pull(11, &[], "Refs #3\nCloses #4");
        p.closing = vec![(2, strings(&["P3"]))];
        let f = fake(vec![p], &[(3, &["prio/P1"]), (4, &["P2"])]);
        run(&f);
        assert_eq!(written(&f), [(11, "prio/P1".into())]);
        // The closing reference came with its labels and is not looked up again.
        assert_eq!(*f.asked.borrow(), [3, 4]);
    }

    #[test]
    fn no_linked_issue_or_no_priority_changes_nothing() {
        let f = fake(
            vec![pull(12, &[], "No issue here"), pull(13, &[], "Fixes #5")],
            &[(5, &["bug"])],
        );
        let out = run(&f);
        assert!(written(&f).is_empty() && out.done.is_empty() && out.stopped.is_none());
    }

    #[test]
    fn a_pull_request_with_a_priority_is_left_alone() {
        let f = fake(vec![pull(14, &["P3"], "Fixes #1")], &[(1, &["P0"])]);
        run(&f);
        assert!(written(&f).is_empty());
        assert!(f.asked.borrow().is_empty());
    }

    #[test]
    fn a_paused_label_counts_as_a_priority() {
        let f = fake(
            vec![
                pull(15, &["P?"], "Fixes #1"),
                pull(16, &[], "Fixes #2\nRefs #1"),
                pull(17, &[], "Fixes #2"),
            ],
            &[(1, &["P9"]), (2, &["priority: p?"])],
        );
        run(&f);
        // #15 is paused already; a real priority beats a paused one.
        assert_eq!(
            written(&f),
            [(16, "P9".into()), (17, "priority: p?".into())]
        );
    }

    #[test]
    fn no_calls_once_the_budget_is_used() {
        let f = fake(vec![pull(10, &[], "Fixes #1")], &[(1, &["P1"])]);
        let out = pass(&f, &HashSet::new(), || Some("budget used up".into()));
        assert!(written(&f).is_empty());
        assert_eq!(out.stopped.as_deref(), Some("budget used up"));
    }

    #[test]
    fn a_failed_write_is_shown_and_not_repeated() {
        let mut f = fake(vec![pull(10, &[], "Fixes #1")], &[(1, &["P1"])]);
        f.refuse = Some("HTTP 403: Resource not accessible");
        let mut app = crate::tests::app();
        app.labelled(run(&f));
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .0
                .contains("could not label #10 P1")
        );
        assert_eq!(app.modals.len(), 1);
        f.refuse = None;
        pass(&f, &app.label_failures, || None);
        assert!(written(&f).is_empty());
    }

    #[test]
    fn with_the_setting_off_a_refresh_writes_nothing() {
        let mut app = crate::tests::app();
        assert!(!app.settings.auto_label);
        app.refresh();
        // Only the list itself is loaded.
        assert_eq!((app.busy, app.labelling), (1, false));
        app.settings.auto_label = true;
        app.settings.hourly_calls = 0;
        app.refresh();
        assert!(app.labelling);
    }
}
