//! Loading long lists a page at a time.

use crate::gh::pages::{self, PAGE, Page};
use crate::gh::{Gh, Run};

use super::{App, Section, Tone};

/// How far one list has been loaded. It belongs to the list's current state filter
/// and is dropped when that or the repository changes.
#[derive(Debug, Default)]
pub struct Paging {
    /// Pages held, which a refresh reads again.
    pages: usize,
    /// Asks for the page after the last one held; `None` at the end.
    next: Option<String>,
    /// The next page is on its way.
    pub loading: bool,
    /// The newest runs are being polled.
    pub polling: bool,
    /// The last attempt failed; moving about does not try again by itself.
    failed: bool,
}

impl Paging {
    pub fn wanted(&self) -> usize {
        self.pages.max(1)
    }

    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }

    /// The list was read from the top.
    pub fn replaced(&mut self, pages: usize, next: Option<String>) {
        *self = Paging {
            pages,
            next,
            ..Default::default()
        };
    }

    /// Claims the next page. `None` if there is none or it is already on its way,
    /// and also after a failure unless the user `asked`.
    pub fn begin(&mut self, asked: bool) -> Option<String> {
        if self.loading || (self.failed && !asked) {
            return None;
        }
        let next = self.next.clone()?;
        self.loading = true;
        self.failed = false;
        Some(next)
    }

    pub fn appended(&mut self, next: Option<String>) {
        self.loading = false;
        self.pages = self.wanted() + 1;
        self.next = next;
    }

    pub fn fail(&mut self) {
        self.loading = false;
        self.failed = true;
    }

    /// Newer items were added at the top; a refresh must still reach the old ones.
    fn grew(&mut self, items: usize) {
        self.pages = self.wanted().max(items.div_ceil(PAGE));
    }
}

/// A page of one of the lists.
enum Fetched {
    Issues(Page<crate::gh::Issue>),
    Pulls(Page<crate::gh::PullRequest>),
    Runs(Page<Run>),
    Workflows(Page<crate::gh::Workflow>),
    Runners(Page<crate::gh::Runner>),
}

/// Puts the newest runs in front of the ones already held. Runs are ordered by id,
/// so everything older than the last fetched one is kept as it was.
fn merge_newest(held: &mut Vec<Run>, mut newest: Vec<Run>) {
    let Some(oldest) = newest.iter().map(|r| r.database_id).min() else {
        return;
    };
    newest.extend(held.drain(..).filter(|r| r.database_id < oldest));
    *held = newest;
}

/// Reads from the top until the run `anchor` is covered, in at most `most` pages.
fn newest_runs(
    gh: &Gh,
    workflow: Option<u64>,
    anchor: u64,
    most: usize,
) -> anyhow::Result<Vec<Run>> {
    let names = gh.workflow_names();
    let mut runs = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..most {
        let page = gh.runs_page(workflow, &names, after.as_deref())?;
        pages::append(&mut runs, page.items);
        after = page.next;
        if after.is_none() || runs.iter().any(|r: &Run| r.database_id <= anchor) {
            break;
        }
    }
    Ok(runs)
}

impl App {
    pub fn paging(&self, section: Section) -> &Paging {
        &self.panes[section.index()].paging
    }

    /// Reads a list from its first page, for use when its filter has changed.
    pub fn restart(&mut self, section: Section) {
        match section {
            Section::Issues => self.issues.clear(),
            Section::Pulls => self.pulls.clear(),
            Section::Runs => self.runs.clear(),
            _ => {}
        }
        let pane = &mut self.panes[section.index()];
        pane.paging = Paging::default();
        pane.selected = 0;
        pane.offset = 0;
        pane.loaded = false;
        self.load(section);
    }

    /// Adds the next page of a list, if there is one. `asked` is true when the user
    /// asked for it outright rather than by reaching the end of the list.
    pub fn load_more(&mut self, section: Section, asked: bool) {
        let pane = &mut self.panes[section.index()];
        // A reload in progress replaces the cursor this page would be read from.
        if pane.loading {
            return;
        }
        let Some(after) = pane.paging.begin(asked) else {
            return;
        };
        let generation = pane.generation;
        let issue_state = super::ISSUE_STATES[self.issue_state];
        let pull_state = super::PULL_STATES[self.pull_state];
        let workflow = self.run_filter.as_ref().map(|f| f.0);
        self.spawn(
            move |gh| {
                let after = Some(after.as_str());
                Ok(match section {
                    Section::Issues => Fetched::Issues(gh.issues_page(issue_state, after)?),
                    Section::Pulls => Fetched::Pulls(gh.pulls_page(pull_state, after)?),
                    Section::Runs => {
                        Fetched::Runs(gh.runs_page(workflow, &gh.workflow_names(), after)?)
                    }
                    Section::Workflows => Fetched::Workflows(gh.workflows_page(after)?),
                    Section::Runners => Fetched::Runners(gh.runners_page(after)?),
                    Section::Files | Section::Labels | Section::Roadmap => {
                        anyhow::bail!("this list has no pages")
                    }
                })
            },
            move |app, result| {
                if app.panes[section.index()].generation != generation {
                    return;
                }
                match result {
                    Ok(page) => app.add_page(section, page),
                    Err(e) => {
                        let text = format!("{e:#}");
                        app.note_failure(&text);
                        app.panes[section.index()].paging.fail();
                        app.say(
                            Tone::Bad,
                            format!("Could not load more (M retries): {text}"),
                        );
                    }
                }
            },
        );
    }

    fn add_page(&mut self, section: Section, page: Fetched) {
        // The selection stays on its item, and the scroll position is left alone.
        let keep = self.selected_id(section);
        let next = match page {
            Fetched::Issues(p) => {
                pages::append(&mut self.issues, p.items);
                p.next
            }
            Fetched::Pulls(p) => {
                pages::append(&mut self.pulls, p.items);
                p.next
            }
            Fetched::Runs(p) => {
                pages::append(&mut self.runs, p.items);
                p.next
            }
            Fetched::Workflows(p) => {
                pages::append(&mut self.workflows, p.items);
                p.next
            }
            Fetched::Runners(p) => {
                pages::append(&mut self.runners, p.items);
                p.next
            }
        };
        self.panes[section.index()].paging.appended(next);
        self.reselect(section, keep);
    }

    /// Brings the runs up to date without reading every loaded page again.
    pub fn poll_runs(&mut self) {
        let section = Section::Runs;
        let pane = &mut self.panes[section.index()];
        if pane.loading || pane.paging.polling {
            return;
        }
        pane.paging.polling = true;
        let generation = pane.generation;
        let most = pane.paging.wanted() + 1;
        let anchor = (self.runs.iter().filter(|r| r.is_active()))
            .map(|r| r.database_id)
            .min()
            .unwrap_or(u64::MAX);
        let workflow = self.run_filter.as_ref().map(|f| f.0);
        self.spawn(
            move |gh| newest_runs(&gh, workflow, anchor, most),
            move |app, result| {
                if app.panes[section.index()].generation != generation {
                    return;
                }
                let keep = app.selected_id(section);
                let error = match result {
                    Ok(newest) => {
                        merge_newest(&mut app.runs, newest);
                        None
                    }
                    Err(e) => {
                        let text = format!("{e:#}");
                        app.note_failure(&text);
                        Some(text)
                    }
                };
                let held = app.runs.len();
                let pane = &mut app.panes[section.index()];
                pane.paging.polling = false;
                pane.paging.grew(held);
                pane.error = error;
                app.reselect(section, keep);
                app.show_pinned(section);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::Issue;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn issues(numbers: std::ops::Range<u64>) -> Vec<Issue> {
        numbers
            .map(|number| Issue {
                number,
                ..Default::default()
            })
            .collect()
    }

    /// An app holding the first page of issues, with more to come.
    fn app() -> App {
        let mut app = crate::tests::app();
        app.issues = issues(0..100);
        let pane = &mut app.panes[Section::Issues.index()];
        pane.loaded = true;
        pane.paging.replaced(1, Some("cursor".into()));
        app
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    #[test]
    fn reaching_the_end_loads_once() {
        let mut app = app();
        press(&mut app, KeyCode::Down);
        assert!(!app.paging(Section::Issues).loading);
        press(&mut app, KeyCode::End);
        assert!(app.paging(Section::Issues).loading);
        assert_eq!(app.busy, 1);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('M'));
        assert_eq!(app.busy, 1);
    }

    #[test]
    fn a_page_is_appended_and_the_selection_stays() {
        let mut app = app();
        app.panes[0].selected = 99;
        app.panes[0].offset = 80;
        app.panes[0].paging.begin(false);
        // GitHub may repeat an item when the list has moved.
        app.add_page(
            Section::Issues,
            Fetched::Issues(Page {
                items: issues(99..200),
                next: Some("later".into()),
            }),
        );
        assert_eq!(app.issues.len(), 200);
        assert_eq!((app.panes[0].selected, app.panes[0].offset), (99, 80));
        let paging = app.paging(Section::Issues);
        assert_eq!((paging.wanted(), paging.loading), (2, false));
        assert!(paging.has_more());
    }

    #[test]
    fn nothing_is_asked_for_at_the_end_of_the_data() {
        let mut app = app();
        app.panes[0].paging.begin(false);
        app.panes[0].paging.appended(None);
        press(&mut app, KeyCode::End);
        press(&mut app, KeyCode::Char('M'));
        assert_eq!(app.busy, 0);
        assert!(!app.paging(Section::Issues).has_more());
    }

    #[test]
    fn a_failure_waits_for_the_user() {
        let mut paging = Paging::default();
        paging.replaced(1, Some("c".into()));
        assert!(paging.begin(false).is_some());
        paging.fail();
        assert_eq!(paging.begin(false), None);
        assert_eq!(paging.begin(true).as_deref(), Some("c"));
    }

    #[test]
    fn a_refresh_keeps_the_pages_and_a_new_filter_drops_them() {
        let mut app = app();
        app.panes[0].paging.begin(false);
        app.panes[0].paging.appended(Some("c".into()));
        app.refresh();
        assert_eq!(app.paging(Section::Issues).wanted(), 2);
        assert_eq!(app.issues.len(), 100);
        press(&mut app, KeyCode::Char('f'));
        let paging = app.paging(Section::Issues);
        assert_eq!((paging.wanted(), paging.has_more()), (1, false));
        assert!(app.issues.is_empty());
        // The other lists have pages of their own.
        app.panes[1].paging.replaced(3, None);
        app.restart(Section::Issues);
        assert_eq!(app.paging(Section::Pulls).wanted(), 3);
    }

    #[test]
    fn polling_updates_the_newest_runs_only() {
        let run = |database_id, status: &str| Run {
            database_id,
            status: status.into(),
            ..Default::default()
        };
        let mut held = vec![run(3, "queued"), run(2, "completed"), run(1, "completed")];
        merge_newest(&mut held, vec![run(4, "queued"), run(3, "completed")]);
        let got: Vec<_> = held
            .iter()
            .map(|r| (r.database_id, r.status.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (4, "queued"),
                (3, "completed"),
                (2, "completed"),
                (1, "completed")
            ]
        );
    }
}
