//! The labels the board reads, offered once per repository. On the first connection
//! the missing ones are listed and, if the user agrees, created. Existing labels are
//! never edited, renamed, recoloured or deleted.

use std::rc::Rc;

use anyhow::Result;

use crate::gh::Gh;
use crate::modal::ModalKind;
use crate::settings::LabelSetup;
use crate::stats::{is_blocked, is_paused, priority_of};

use super::{App, Section, Tone};

/// A label the board needs.
#[derive(Debug, PartialEq, Eq)]
pub struct Template {
    pub name: &'static str,
    /// Six hex digits, without `#`.
    pub color: &'static str,
    pub description: &'static str,
}

const fn label(name: &'static str, color: &'static str, description: &'static str) -> Template {
    Template {
        name,
        color,
        description,
    }
}

pub const TEMPLATE: &[Template] = &[
    label(
        "P1",
        "B60205",
        "Unsafe or wrong output, crash or data loss. Defects only; fix first",
    ),
    label(
        "P2",
        "D93F0B",
        "Main is broken, or a regression in the last release with no workaround. Defects only",
    ),
    label(
        "P3",
        "E99695",
        "Wrong behaviour that a user hits, with a workaround. Defects only",
    ),
    label(
        "P4",
        "F9A03F",
        "Work the maintainer asked for, for the next release. Quote the request in the issue",
    ),
    label(
        "P5",
        "FBCA04",
        "Tooling and agent support: keep up with what shipped, unblock contributors",
    ),
    label("P6", "C2E0C6", "Accepted enhancement, not scheduled"),
    label(
        "P7",
        "BFD4F2",
        "Owed polish and small fixes: wording, layout, a missing test. Default for follow-ups",
    ),
    label(
        "P8",
        "C5DEF5",
        "Larger idea that needs design or research before code",
    ),
    label(
        "P9",
        "D4D4D4",
        "Someday: not picked while other work is free",
    ),
    label(
        "P?",
        "D4C5F9",
        "Paused: not picked until the maintainer sets a real priority",
    ),
    label(
        "blocked",
        "B60205",
        "Waiting on another issue or a decision",
    ),
];

/// A priority label, the paused `P?` included.
fn is_priority(label: &str) -> bool {
    priority_of(label).is_some() || is_paused(label)
}

/// Whether `existing` does the job of the template label `wanted`, in any format the
/// board reads. GitHub compares label names without regard to case.
fn covers(existing: &str, wanted: &str) -> bool {
    existing.eq_ignore_ascii_case(wanted)
        || priority_of(wanted).is_some_and(|p| priority_of(existing) == Some(p))
        || (is_paused(wanted) && is_paused(existing))
        || (is_blocked(wanted) && is_blocked(existing))
}

/// Written like the template's priorities: `P` and a digit or `?`, in either case.
fn template_format(label: &str) -> bool {
    matches!(label.as_bytes(), [b'p' | b'P', d] if d.is_ascii_digit() || *d == b'?')
}

/// What a repository lacks.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Missing {
    pub labels: Vec<&'static Template>,
    /// A priority label in the repository's own format, if there is one. The
    /// template's priorities are then left out, so as not to add a second set.
    pub own_format: Option<String>,
}

pub fn missing(existing: &[String]) -> Missing {
    let own_format = existing
        .iter()
        .find(|l| is_priority(l) && !template_format(l))
        .cloned();
    let labels = TEMPLATE
        .iter()
        .filter(|t| own_format.is_none() || !is_priority(t.name))
        .filter(|t| !existing.iter().any(|e| covers(e, t.name)))
        .collect();
    Missing { labels, own_format }
}

/// What the setup needs from GitHub.
pub trait Remote {
    fn label_names(&self) -> Result<Vec<String>>;
    fn can_create(&self) -> Result<bool>;
    fn create(&self, label: &Template) -> Result<()>;
}

impl Remote for Gh {
    fn label_names(&self) -> Result<Vec<String>> {
        Ok(self.labels()?.into_iter().map(|l| l.name).collect())
    }

    fn can_create(&self) -> Result<bool> {
        self.can_create_labels()
    }

    fn create(&self, label: &Template) -> Result<()> {
        // Without `--force`, so an existing label is refused rather than changed.
        self.create_label(label.name, label.color, label.description)
    }
}

/// What the first look at a repository found.
#[derive(Debug, PartialEq)]
pub enum Found {
    Complete,
    /// Labels are missing, but this account may not create them.
    ReadOnly(Missing),
    Missing(Missing),
}

/// Reads the labels, and the permission only if something is missing.
pub fn inspect(remote: &impl Remote) -> Result<Found> {
    let missing = missing(&remote.label_names()?);
    Ok(if missing.labels.is_empty() {
        Found::Complete
    } else if remote.can_create()? {
        Found::Missing(missing)
    } else {
        Found::ReadOnly(missing)
    })
}

#[derive(Debug, Default)]
pub struct Created {
    pub done: Vec<&'static str>,
    /// The label that failed, and why. Nothing after it was tried.
    pub failed: Option<(&'static str, String)>,
}

/// Creates the agreed labels that are still missing. The labels are read again
/// first, as someone may have added some since the question was asked.
pub fn create(remote: &impl Remote, agreed: &[&'static Template]) -> Result<Created> {
    let now = missing(&remote.label_names()?);
    let mut out = Created::default();
    for &t in agreed.iter().filter(|t| now.labels.contains(t)) {
        match remote.create(t) {
            Ok(()) => out.done.push(t.name),
            Err(e) => {
                out.failed = Some((t.name, format!("{e:#}")));
                break;
            }
        }
    }
    Ok(out)
}

fn names(labels: &[&Template]) -> String {
    labels.iter().map(|t| t.name).collect::<Vec<_>>().join(", ")
}

impl App {
    /// The repository's key in the settings.
    fn setup_key(&self) -> String {
        self.gh.repo.to_lowercase()
    }

    /// Looks at the labels of a repository the first time it is opened. Nothing is
    /// read once the question has been settled for it, or asked this session.
    pub fn check_labels(&mut self) {
        let key = self.setup_key();
        if self.detached()
            || self.settings.label_setup.contains_key(&key)
            || self.labels_seen.contains(&key)
        {
            return;
        }
        if let Some(why) = self.auto_paused() {
            self.say(Tone::Info, format!("Label check skipped: {why}"));
            return;
        }
        self.spawn(|gh| inspect(&gh), |app, result| app.inspected(result));
    }

    fn inspected(&mut self, result: Result<Found>) {
        let found = match result {
            Ok(found) => found,
            Err(e) => {
                let text = format!("{e:#}");
                self.note_failure(&text);
                self.say(
                    Tone::Bad,
                    format!("Could not check the board labels: {text}"),
                );
                return;
            }
        };
        match found {
            Found::Complete => self.settle(LabelSetup::Done),
            Found::ReadOnly(missing) => {
                self.labels_seen.insert(self.setup_key());
                self.say(
                    Tone::Info,
                    format!(
                        "Board labels missing ({}); no permission to create labels, read-only",
                        names(&missing.labels)
                    ),
                );
            }
            Found::Missing(missing) => self.label_offer = Some(missing),
        }
    }

    /// Asks about the missing labels once no other dialog is open. True if it did.
    pub fn offer_labels(&mut self) -> bool {
        let free = (self.modals.iter()).all(|m| matches!(m.kind, ModalKind::Statistics));
        if !free || self.detached() {
            return false;
        }
        let Some(missing) = self.label_offer.take() else {
            return false;
        };
        self.labels_seen.insert(self.setup_key());
        let mut text = format!(
            "{} lacks labels that the board reads. Create these?\n\n{}\n\n",
            self.gh.repo,
            names(&missing.labels)
        );
        if let Some(own) = &missing.own_format {
            text.push_str(&format!(
                "Priorities are left out: the repository has its own format ({own}).\n"
            ));
        }
        text.push_str(
            "The descriptions say what each label means. Existing labels are not changed.",
        );
        text.push_str(if self.config_path.is_some() {
            " The answer is remembered for this repository."
        } else {
            " Settings are not saved, so the answer holds for this session only."
        });
        let agreed = missing.labels;
        self.open(ModalKind::Confirm {
            title: "Set up board labels".into(),
            text,
            on_yes: Rc::new(move |app| app.create_labels(agreed.clone())),
            on_no: Some(Rc::new(|app| {
                app.settle(LabelSetup::Declined);
                app.say(Tone::Info, "No labels created; not asked again");
            })),
            scroll: 0,
            unseen: None,
        });
        true
    }

    fn create_labels(&mut self, agreed: Vec<&'static Template>) {
        self.say(Tone::Info, "Creating labels…");
        self.spawn(
            move |gh| create(&gh, &agreed),
            |app, result| app.created(result),
        );
    }

    fn created(&mut self, result: Result<Created>) {
        let out = match result {
            Ok(out) => out,
            Err(e) => {
                let text = format!("{e:#}");
                self.note_failure(&text);
                self.say(Tone::Bad, format!("No labels created: {text}"));
                return;
            }
        };
        if !out.done.is_empty() {
            self.after_change(&[Section::Labels]);
        }
        let made = match out.done.join(", ") {
            none if none.is_empty() => "none".to_string(),
            list => list,
        };
        let Some((name, error)) = out.failed else {
            self.settle(LabelSetup::Done);
            self.say(Tone::Good, format!("Labels created: {made}"));
            return;
        };
        // Not settled, so the question comes back on the next connection; it is
        // not retried before that.
        self.note_failure(&error);
        self.say(Tone::Bad, format!("Could not create label {name}"));
        self.error(
            "Label setup stopped",
            format!(
                "Created: {made}\nCould not create {name}: {error}\n\nNothing after it was \
                 tried. You will be asked again when this repository is next opened."
            ),
        );
    }

    /// Remembers how the question was settled for this repository.
    fn settle(&mut self, how: LabelSetup) {
        let key = self.setup_key();
        self.labels_seen.insert(key.clone());
        self.settings.label_setup.insert(key, how);
        self.save_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        labels: RefCell<Vec<String>>,
        read_only: bool,
        refuse: Option<&'static str>,
        written: RefCell<Vec<String>>,
    }

    impl Remote for Fake {
        fn label_names(&self) -> Result<Vec<String>> {
            Ok(self.labels.borrow().clone())
        }

        fn can_create(&self) -> Result<bool> {
            Ok(!self.read_only)
        }

        fn create(&self, label: &Template) -> Result<()> {
            self.written.borrow_mut().push(label.name.into());
            if let Some(e) = self.refuse {
                bail!(e);
            }
            self.labels.borrow_mut().push(label.name.into());
            Ok(())
        }
    }

    fn fake(labels: &[&str]) -> Fake {
        Fake {
            labels: RefCell::new(labels.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        }
    }

    /// Connects once: inspects and, if asked, agrees to create everything offered.
    fn connect(f: &Fake) -> Vec<String> {
        f.written.borrow_mut().clear();
        if let Found::Missing(m) = inspect(f).unwrap() {
            create(f, &m.labels).unwrap();
        }
        f.written.borrow().clone()
    }

    fn all_names() -> Vec<String> {
        TEMPLATE.iter().map(|t| t.name.to_string()).collect()
    }

    #[test]
    fn descriptions_fit_github() {
        for t in TEMPLATE {
            assert!(t.description.len() <= 100, "{}", t.name);
            assert!(t.color.len() == 6 && t.color.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    #[test]
    fn no_labels_creates_the_whole_template_and_a_second_connection_nothing() {
        let f = fake(&[]);
        assert_eq!(connect(&f), all_names());
        assert_eq!(inspect(&f).unwrap(), Found::Complete);
        assert!(connect(&f).is_empty());
    }

    #[test]
    fn some_labels_creates_only_the_rest() {
        // Case differs, and blocked is spelt the repository's way.
        let f = fake(&["p1", "P2", "bug", "Status: On hold", "P9"]);
        let wanted: Vec<String> = ["P3", "P4", "P5", "P6", "P7", "P8", "P?"]
            .map(String::from)
            .into();
        assert_eq!(connect(&f), wanted);
        assert!(connect(&f).is_empty());
    }

    #[test]
    fn another_priority_format_is_not_doubled() {
        for own in ["priority: p1", "prio/P2", "priority-3", "priority: p?"] {
            let found = missing(&[own.to_string()]);
            assert_eq!(names(&found.labels), "blocked", "{own}");
            assert_eq!(found.own_format.as_deref(), Some(own));
        }
        let f = fake(&["priority: p1", "blocked"]);
        assert!(connect(&f).is_empty());
    }

    #[test]
    fn without_write_permission_nothing_is_written() {
        let mut f = fake(&["P1"]);
        f.read_only = true;
        let found = inspect(&f).unwrap();
        assert!(matches!(&found, Found::ReadOnly(m) if m.labels.len() == 10));
        let mut app = crate::tests::app();
        app.inspected(Ok(found));
        assert!(app.label_offer.is_none() && !app.offer_labels());
        assert!(app.status.as_ref().unwrap().0.contains("no permission"));
        // Not remembered, as the permission may change; not asked again this session.
        assert!(app.settings.label_setup.is_empty());
        app.check_labels();
        assert_eq!(app.busy, 0);
        assert!(f.written.borrow().is_empty());
    }

    #[test]
    fn a_failed_write_stops_and_is_not_settled() {
        let mut f = fake(&[]);
        f.refuse = Some("HTTP 403: Resource not accessible by integration");
        let out = create(&f, &TEMPLATE.iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(*f.written.borrow(), ["P1"]);
        let mut app = crate::tests::app();
        app.created(Ok(out));
        assert_eq!(app.modals.len(), 1);
        assert!(app.settings.label_setup.is_empty());
    }

    #[test]
    fn labels_added_meanwhile_are_not_created_again() {
        let f = fake(&[]);
        let Found::Missing(m) = inspect(&f).unwrap() else {
            panic!("expected missing labels")
        };
        f.labels
            .borrow_mut()
            .extend(["P1".into(), "priority: p2".into()]);
        create(&f, &m.labels).unwrap();
        assert_eq!(*f.written.borrow(), ["blocked"]);
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    #[test]
    fn the_question_waits_for_dialogs_and_the_answer_is_remembered() {
        let mut app = crate::tests::app();
        app.inspected(Ok(Found::Missing(missing(&[]))));
        app.error("Something else", "first");
        assert!(!app.offer_labels());
        press(&mut app, KeyCode::Esc);
        assert!(app.offer_labels());
        let Some(ModalKind::Confirm { text, .. }) = app.modals.last().map(|m| &m.kind) else {
            panic!("expected the question");
        };
        assert!(text.contains("P1, P2") && text.contains("P?, blocked"));
        press(&mut app, KeyCode::Char('n'));
        assert!(app.modals.is_empty());
        assert_eq!(
            app.settings.label_setup.get("octo/demo"),
            Some(&LabelSetup::Declined)
        );
        // A later connection to the same repository reads nothing.
        app.labels_seen.clear();
        app.check_labels();
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn escape_postpones_and_nothing_is_asked_without_a_repository() {
        let mut app = crate::tests::app();
        app.inspected(Ok(Found::Missing(missing(&[]))));
        assert!(app.offer_labels());
        press(&mut app, KeyCode::Esc);
        assert!(app.modals.is_empty() && app.settings.label_setup.is_empty());

        let mut app = crate::tests::app();
        app.gh.repo.clear();
        app.label_offer = Some(missing(&[]));
        assert!(!app.offer_labels());
        app.check_labels();
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn a_complete_repository_is_remembered_quietly() {
        let mut app = crate::tests::app();
        app.inspected(Ok(Found::Complete));
        assert!(app.modals.is_empty() && app.status.is_none());
        assert_eq!(
            app.settings.label_setup.get("octo/demo"),
            Some(&LabelSetup::Done)
        );
    }
}
