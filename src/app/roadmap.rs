//! The Roadmap page: reads a roadmap file and the states of the issues it lists,
//! and shows its areas as a tree of milestones and issues. It never writes.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Result, anyhow};

use crate::gh::{Gh, roadmap::MOST_PAGES, valid_repo};
use crate::modal::Field;
use crate::roadmap::{Area, Milestone, Roadmap, States};
use crate::settings::RoadmapSource;

use super::{App, Section, Tone};

/// One line of the roadmap list: indices into the areas and their milestones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Area(usize),
    Milestone(usize, usize),
    Issue(usize, usize, u64),
}

/// What the page shows.
#[derive(Debug, Default)]
pub struct RoadmapView {
    /// No roadmap file is set for this repository.
    pub unset: bool,
    pub doc: Option<Roadmap>,
    /// `None` when the issue states could not be read.
    pub states: Option<States>,
    /// Why something is missing, shown above the area.
    pub note: Option<String>,
    /// Where the file came from.
    pub origin: String,
    /// The repository whose issues the file lists.
    pub repo: String,
    /// Areas whose milestones are shown, by id.
    pub expanded: HashSet<String>,
    seeded: bool,
    pub rows: Vec<Row>,
}

/// A finished read of the roadmap.
pub struct Loaded {
    doc: Roadmap,
    states: Option<States>,
    note: Option<String>,
    origin: String,
    repo: String,
    /// The error of a failed issue-state read, for the rate-limit back-off.
    failure: Option<String>,
}

/// What a load of the page came to.
pub enum Outcome {
    /// No roadmap file is set for this repository.
    Unset,
    /// Nothing was read, for this reason; what is shown stays.
    Held(String),
    Loaded(Box<Loaded>),
}

/// A local file, if `path` names one: absolute, or starting with `./`, `../` or `~/`.
/// A path in a repository never starts like that.
pub fn local_path(path: &str) -> Option<PathBuf> {
    let p = path.trim();
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        return Some(PathBuf::from(home).join(rest));
    }
    let relative = ["./", "../", ".\\", "..\\"]
        .iter()
        .any(|s| p.starts_with(s));
    let local = relative || p.starts_with('/') || std::path::Path::new(p).is_absolute();
    local.then(|| PathBuf::from(p))
}

/// Reads the file, then the issue states unless `paused` says why not. The
/// hourly `budget` is checked again before each page of issues.
pub fn fetch(
    gh: &Gh,
    source: &RoadmapSource,
    paused: Option<String>,
    reserve: u64,
    budget: usize,
) -> Result<Loaded> {
    let issues = gh.for_repo(source.repo.trim())?;
    let (text, origin) = match local_path(&source.path) {
        Some(file) => {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| anyhow!("Could not read the roadmap file {}: {e}", file.display()))?;
            (text, file.display().to_string())
        }
        None => {
            let at = match source.git_ref.trim() {
                "" => String::new(),
                r => format!(" @ {r}"),
            };
            let path = source.path.trim();
            let text = issues.file_text(path, source.git_ref.trim())?;
            (text, format!("{}: {path}{at}", issues.repo))
        }
    };
    let doc = crate::roadmap::parse(&text).map_err(|e| anyhow!("{origin}, {e}"))?;
    let quota_low = || {
        let quota = (reserve > 0).then(|| issues.quota().ok()).flatten()?;
        super::preferences::quota_low(&quota, reserve)
    };
    let wanted = doc.numbers();
    let mut note = None;
    let mut failure = None;
    let hold = || super::preferences::over_budget(budget);
    let states = match paused.or_else(quota_low) {
        Some(why) => {
            note = Some(format!("Issue states not read: {why}. r tries again."));
            None
        }
        None => match issues
            .roadmap_issues(&wanted, MOST_PAGES, &hold)
            .map(|mut read| {
                if read.complete
                    && read.stopped.is_none()
                    && let Err(e) = issues.roadmap_pulls(&wanted, &mut read, &hold)
                {
                    // The issues that were read stay.
                    let text = format!("{e:#}");
                    failure = Some(text.clone());
                    read.stopped = Some(text);
                }
                read
            }) {
            Ok(read) => {
                let missing = wanted
                    .iter()
                    .filter(|n| !read.states.contains_key(n))
                    .count();
                if let Some(why) = &read.stopped {
                    note = Some(format!(
                        "Issue states read in part: {why}; {missing} listed issues \
                         show as unknown. r tries again."
                    ));
                } else if !read.complete {
                    note = Some(format!(
                        "Read the newest {} issues only; older ones show as unknown.",
                        MOST_PAGES * crate::gh::pages::PAGE
                    ));
                } else if missing > 0 {
                    let what = if missing == 1 {
                        "number is"
                    } else {
                        "numbers are"
                    };
                    note = Some(format!(
                        "{missing} listed {what} not an issue or pull request of {} (moved \
                         or deleted); counted as not done.",
                        issues.repo
                    ));
                }
                Some(read.states)
            }
            Err(e) => {
                let text = format!("{e:#}");
                note = Some(format!("Issue states not read: {text}. r tries again."));
                failure = Some(text);
                None
            }
        },
    };
    Ok(Loaded {
        doc,
        states,
        note,
        origin,
        repo: issues.repo.clone(),
        failure,
    })
}

impl App {
    fn roadmap_key(&self) -> String {
        self.gh.repo.to_lowercase()
    }

    /// The roadmap file set for the open repository.
    pub fn roadmap_source(&self) -> Option<RoadmapSource> {
        self.settings
            .roadmap
            .get(&self.roadmap_key())
            .filter(|s| !s.path.trim().is_empty())
            .cloned()
    }

    /// The background job that loads the page.
    pub(super) fn roadmap_job(&mut self) -> impl FnOnce(Gh) -> Result<Outcome> + Send + 'static {
        let source = self.roadmap_source();
        let paused = self.auto_paused();
        // After a rate limit nothing at all is sent until the back-off ends.
        let held = paused
            .clone()
            .filter(|_| self.backed_off.is_some_and(|until| Instant::now() < until));
        if held.is_none() {
            // Out-of-date rows must not stay on screen if the new read fails.
            self.roadmap.doc = None;
            self.roadmap.rows.clear();
        }
        let reserve = self.settings.reserve_percent;
        let budget = self.settings.hourly_calls;
        move |gh| match (source, held) {
            (None, _) => Ok(Outcome::Unset),
            (Some(_), Some(why)) => Ok(Outcome::Held(why)),
            (Some(s), None) => {
                fetch(&gh, &s, paused, reserve, budget).map(|l| Outcome::Loaded(Box::new(l)))
            }
        }
    }

    pub(super) fn set_roadmap(&mut self, outcome: Outcome) {
        let loaded = match outcome {
            Outcome::Unset => None,
            Outcome::Held(why) => {
                let view = &mut self.roadmap;
                view.unset = false;
                let shown = if view.doc.is_some() {
                    " What is shown is from the last read."
                } else {
                    ""
                };
                view.note = Some(format!("Not read: {why}.{shown} r tries again."));
                return;
            }
            Outcome::Loaded(l) => Some(*l),
        };
        if let Some(text) = loaded.as_ref().and_then(|l| l.failure.as_deref()) {
            self.note_failure(text);
        }
        let view = &mut self.roadmap;
        view.unset = loaded.is_none();
        let Some(l) = loaded else {
            view.doc = None;
            view.states = None;
            view.note = None;
            view.rows.clear();
            return;
        };
        if !view.seeded {
            // The active areas start open.
            view.seeded = true;
            view.expanded = l
                .doc
                .areas
                .iter()
                .filter(|a| a.is_active())
                .map(|a| a.id.clone())
                .collect();
        }
        (view.states, view.note, view.origin, view.repo) = (l.states, l.note, l.origin, l.repo);
        view.doc = Some(l.doc);
        self.rebuild_roadmap();
    }

    fn rebuild_roadmap(&mut self) {
        let view = &mut self.roadmap;
        view.rows.clear();
        let Some(doc) = &view.doc else { return };
        for (a, area) in doc.areas.iter().enumerate() {
            view.rows.push(Row::Area(a));
            if !view.expanded.contains(&area.id) {
                continue;
            }
            for (m, milestone) in area.milestones.iter().enumerate() {
                view.rows.push(Row::Milestone(a, m));
                view.rows
                    .extend(milestone.issues.iter().map(|&n| Row::Issue(a, m, n)));
            }
        }
    }

    pub fn roadmap_row(&self) -> Option<Row> {
        self.selected_index(Section::Roadmap)
            .and_then(|i| self.roadmap.rows.get(i).copied())
    }

    pub fn roadmap_area(&self, a: usize) -> Option<&Area> {
        self.roadmap.doc.as_ref().and_then(|d| d.areas.get(a))
    }

    fn roadmap_milestone(&self, a: usize, m: usize) -> Option<&Milestone> {
        self.roadmap_area(a).and_then(|area| area.milestones.get(m))
    }

    /// Opens or closes the area of the selected row; true if it was an area row.
    pub fn toggle_area(&mut self, open: Option<bool>) -> bool {
        let Some(Row::Area(a)) = self.roadmap_row() else {
            return false;
        };
        let Some(id) = self.roadmap_area(a).map(|x| x.id.clone()) else {
            return false;
        };
        let is_open = self.roadmap.expanded.contains(&id);
        if open.unwrap_or(!is_open) == is_open {
            return false;
        }
        if is_open {
            self.roadmap.expanded.remove(&id);
        } else {
            self.roadmap.expanded.insert(id);
        }
        self.rebuild_roadmap();
        true
    }

    pub(super) fn roadmap_row_text(&self, i: usize) -> String {
        let issue = |n: u64| {
            let info = self.roadmap.states.as_ref().and_then(|s| s.get(&n));
            let title = info.map(|x| x.title.as_str()).unwrap_or_default();
            let p = info.and_then(|x| x.priority()).unwrap_or_default();
            format!("#{n} {title} {p}")
        };
        match self.roadmap.rows.get(i) {
            Some(&Row::Area(a)) => self
                .roadmap_area(a)
                .map(|x| format!("{} {} {}", x.name, x.status, x.id))
                .unwrap_or_default(),
            Some(&Row::Milestone(a, m)) => self
                .roadmap_milestone(a, m)
                .map(|x| x.name.clone())
                .unwrap_or_default(),
            Some(&Row::Issue(_, _, n)) => issue(n),
            None => String::new(),
        }
    }

    pub(super) fn roadmap_id(&self, i: usize) -> String {
        match self.roadmap.rows.get(i) {
            Some(Row::Area(a)) => format!("a{a}"),
            Some(Row::Milestone(a, m)) => format!("m{a}.{m}"),
            Some(Row::Issue(a, m, n)) => format!("i{a}.{m}.{n}"),
            None => String::new(),
        }
    }

    /// Opens the selected issue on GitHub.
    pub(super) fn browse_roadmap(&mut self) {
        let Some(Row::Issue(_, _, n)) = self.roadmap_row() else {
            return;
        };
        let repo = self.roadmap.repo.clone();
        self.say(Tone::Info, "Opening browser…");
        self.spawn(
            move |gh| gh.for_repo(&repo)?.open_web("issue", n),
            |app, result| {
                if let Err(e) = result {
                    app.error("Could not open a browser", format!("{e:#}"));
                }
            },
        );
    }

    // ----- settings -----

    /// The roadmap rows of the settings dialog, for the open repository.
    pub(super) fn roadmap_fields(&self) -> Vec<Field> {
        let s = self
            .settings
            .roadmap
            .get(&self.roadmap_key())
            .cloned()
            .unwrap_or_default();
        vec![
            Field::line("Roadmap file", &s.path)
                .hint("a path in the repository, or a local file (/… ./… ~/…); empty: none"),
            Field::line("Roadmap repository", &s.repo)
                .hint("owner/name with the file and its issues; empty: this repository"),
            Field::line("Roadmap branch or tag", &s.git_ref).hint("empty: the default branch"),
        ]
    }

    /// The roadmap settings with the dialog's three values for this repository.
    pub(super) fn read_roadmap_fields(
        &self,
        v: &[String],
    ) -> Result<BTreeMap<String, RoadmapSource>, String> {
        let text = |i: usize| v.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
        let source = RoadmapSource {
            path: text(0),
            repo: text(1),
            git_ref: text(2),
        };
        if !source.repo.is_empty() && !valid_repo(&source.repo) {
            return Err("Roadmap repository: use owner/name".into());
        }
        let mut all = self.settings.roadmap.clone();
        let key = self.roadmap_key();
        if key.is_empty() {
            return Ok(all);
        }
        if source == RoadmapSource::default() {
            all.remove(&key);
        } else {
            all.insert(key, source);
        }
        Ok(all)
    }

    /// Reads the roadmap again from its new place.
    pub(super) fn roadmap_moved(&mut self) {
        self.panes[Section::Roadmap.index()].loaded = false;
        self.roadmap = RoadmapView::default();
        if self.section == Section::Roadmap {
            self.load(Section::Roadmap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roadmap::tests::{SAMPLE, info};

    #[test]
    fn local_files_are_told_from_repository_paths() {
        assert!(local_path("docs/roadmap/roadmap.toml").is_none());
        assert!(local_path("roadmap.toml").is_none());
        assert_eq!(local_path("./r.toml"), Some(PathBuf::from("./r.toml")));
        assert!(local_path("/tmp/r.toml").is_some());
        assert!(local_path("../r.toml").is_some());
    }

    #[test]
    fn rows_open_the_active_area_and_toggle() {
        let mut app = crate::tests::app();
        app.section = Section::Roadmap;
        app.set_roadmap(Outcome::Loaded(Box::new(Loaded {
            doc: crate::roadmap::parse(SAMPLE).unwrap(),
            states: Some([(4555, info(4555, true, &["P1"]))].into()),
            note: None,
            origin: String::new(),
            repo: "octo/demo".into(),
            failure: None,
        })));
        // The active first area: its row, 2 milestones with 12 and 4 issues; then area 2.
        assert_eq!(app.roadmap.rows.len(), 1 + 2 + 12 + 4 + 1);
        assert_eq!(app.roadmap.rows[0], Row::Area(0));
        assert_eq!(app.roadmap.rows[2], Row::Issue(0, 0, 4555));
        assert!(app.roadmap_row_text(2).contains("P1"));
        assert!(app.toggle_area(None));
        assert_eq!(app.roadmap.rows, [Row::Area(0), Row::Area(1)]);
        assert!(!app.toggle_area(Some(false)));
    }

    #[test]
    fn key_8_opens_the_page_and_arrows_open_areas() {
        use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let press = |app: &mut App, code| {
            app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        };
        let mut app = crate::tests::app();
        // Nothing is set, so the load asks gh for nothing.
        press(&mut app, KeyCode::Char('8'));
        assert_eq!(app.section, Section::Roadmap);
        app.set_roadmap(Outcome::Loaded(Box::new(Loaded {
            doc: crate::roadmap::parse(SAMPLE).unwrap(),
            states: None,
            note: None,
            origin: String::new(),
            repo: "octo/demo".into(),
            failure: None,
        })));
        press(&mut app, KeyCode::Left);
        assert_eq!(app.roadmap.rows.len(), 2);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Right);
        assert_eq!(app.roadmap.rows.len(), 2 + 2 + 4 + 3);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.roadmap.rows.len(), 2);
    }

    /// Runs the page against a fake `gh`, the program `ISSUES_BOARD_GH` names in a
    /// real run. It answers from files and logs every call. Unix only: it is a
    /// shell script.
    #[cfg(unix)]
    mod with_fake_gh {
        use super::*;
        use crate::app::Section;
        use base64::Engine;
        use serde_json::{Value, json};
        use std::path::Path;
        use std::time::{Duration, Instant};

        const SCRIPT: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls.log"
case "$*" in
  *rate_limit*) cat "$dir/quota.json" ;;
  *graphql*) body=$(cat)
    if [ -f "$dir/graphql.err" ]; then cat "$dir/graphql.err" >&2; exit 1; fi
    case "$body" in
      *pullRequest\(number*)
        if [ -f "$dir/pulls.err" ]; then cat "$dir/pulls.err" >&2; exit 1; fi
        case "$body" in
          *p99999:*) cat "$dir/missing.json"; echo "gh: Could not resolve to a PullRequest" >&2; exit 1 ;;
        esac
        cat "$dir/pulls.json" ;;
      *) cat "$dir/issues.json" ;;
    esac ;;
  *contents/*)
    if [ -f "$dir/contents.json" ]; then cat "$dir/contents.json"
    else echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi ;;
  *) echo "unexpected call: $*" >&2; exit 1 ;;
esac
"#;

        /// A directory with the fake `gh`; `file` is the roadmap it serves, if any.
        fn fake(name: &str, file: Option<&str>) -> PathBuf {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!(
                "issues-board-roadmap-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let gh = dir.join("gh");
            std::fs::write(&gh, SCRIPT).unwrap();
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
            if let Some(text) = file {
                let content = base64::engine::general_purpose::STANDARD.encode(text);
                let reply =
                    json!({"type": "file", "encoding": "base64", "content": content, "sha": "abc"});
                std::fs::write(dir.join("contents.json"), reply.to_string()).unwrap();
            }
            let quota = json!({"resources": {
                "core": {"remaining": 5000, "limit": 5000},
                "graphql": {"remaining": 5000, "limit": 5000}}});
            std::fs::write(dir.join("quota.json"), quota.to_string()).unwrap();
            std::fs::write(dir.join("issues.json"), issues().to_string()).unwrap();
            std::fs::write(dir.join("pulls.json"), pulls(None).to_string()).unwrap();
            dir
        }

        fn node(number: u64, open: bool, labels: &[&str]) -> Value {
            let labels: Vec<Value> = labels.iter().map(|l| json!({"name": l})).collect();
            json!({
                "number": number, "title": format!("Issue {number}"),
                "state": if open { "OPEN" } else { "CLOSED" },
                "labels": {"nodes": labels},
                "closedByPullRequestsReferences": {"nodes": []},
            })
        }

        /// The reply for the one number that is no issue: 5764.
        fn pulls(state: Option<&str>) -> Value {
            let pull = state.map(|state| {
                json!({"number": 5764, "title": "A pull request", "state": state,
                    "labels": {"nodes": []}})
            });
            json!({"data": {"repository": {"p5764": pull}}})
        }

        /// One page of issues for the sample, newest first.
        ///
        /// Area 1: the 12 issues of m1 carry P2, and 5640 of m2 is an open P1, so
        /// 13 are core; 10 are closed: 76 %, and 4679 is next.
        /// Area 2: only 5767 has a priority, so all 7 listed issues are core;
        /// 5764 is missing (no issue) and counts as not done: 6 of 7, 85 %.
        fn issues() -> Value {
            let m1 = [
                4555, 4615, 4636, 4556, 4557, 4629, 4648, 4652, 4800, 4619, 4679, 4745,
            ];
            let mut nodes: Vec<(u64, Value)> = m1
                .iter()
                .enumerate()
                .map(|(i, &n)| (n, node(n, i >= 10, &["P2"])))
                .collect();
            nodes.push((5640, node(5640, true, &["P1", "bug"])));
            for n in [5730, 5784, 5821] {
                nodes.push((n, node(n, true, &[])));
            }
            nodes.push((5767, node(5767, false, &["P3"])));
            for n in [5774, 5800, 5614, 5594, 5763] {
                nodes.push((n, node(n, false, &[])));
            }
            nodes.sort_by_key(|n| std::cmp::Reverse(n.0));
            let nodes: Vec<Value> = nodes.into_iter().map(|n| n.1).collect();
            json!({"data": {"repository": {"items": {
                "pageInfo": {"hasNextPage": false, "endCursor": null},
                "nodes": nodes,
            }}}})
        }

        fn open_page(dir: &Path, path: &str) -> App {
            open_page_with(dir, path, 0)
        }

        fn wait_loaded(app: &mut App) {
            let start = Instant::now();
            while !app.panes[Section::Roadmap.index()].loaded {
                app.receive();
                assert!(start.elapsed() < Duration::from_secs(20), "no reply");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn open_page_with(dir: &Path, path: &str, budget: usize) -> App {
            let mut app = crate::tests::app();
            app.gh = Gh::fake(dir.join("gh").to_str().unwrap());
            app.settings.hourly_calls = budget;
            app.settings.roadmap.insert(
                "octo/demo".into(),
                RoadmapSource {
                    path: path.into(),
                    ..Default::default()
                },
            );
            app.show_section(Section::Roadmap);
            let start = Instant::now();
            while !app.panes[Section::Roadmap.index()].loaded {
                app.receive();
                assert!(start.elapsed() < Duration::from_secs(20), "no reply");
                std::thread::sleep(Duration::from_millis(5));
            }
            app
        }

        fn draw(app: &mut App) {
            use ratatui::{Terminal, backend::TestBackend};
            for (w, h) in [(120, 40), (60, 12), (1, 1)] {
                let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                terminal.draw(|f| crate::ui::draw(f, app, 0)).unwrap();
            }
        }

        fn calls(dir: &Path) -> Vec<String> {
            let log = std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default();
            log.lines().map(str::to_string).collect()
        }

        #[test]
        fn shows_the_sample_with_percent_and_next() {
            let dir = fake("sample", Some(SAMPLE));
            let mut app = open_page(&dir, "docs/roadmap/roadmap.toml");
            assert_eq!(app.panes[Section::Roadmap.index()].error, None);
            let doc = app.roadmap.doc.clone().unwrap();
            let states = app.roadmap.states.clone().unwrap();
            let (first, second) = (&doc.areas[0], &doc.areas[1]);
            assert_eq!((first.order, second.order), (1, 2));

            let p = doc.progress(first, &states);
            assert_eq!(
                (p.done, p.core, p.percent, p.every_listed),
                (10, 13, 76, false)
            );
            assert_eq!(p.open_p1, [5640]);
            assert!(!p.target_met(first) && !p.no_open_p1());
            assert_eq!(doc.next_issue(first, &states), Some(4679));

            let p = doc.progress(second, &states);
            assert_eq!(
                (p.done, p.core, p.percent, p.every_listed),
                (6, 7, 85, true)
            );
            assert_eq!(p.unknown, 1);
            assert!(p.target_met(second) && p.no_open_p1());
            assert!(
                app.roadmap
                    .note
                    .as_deref()
                    .unwrap()
                    .contains("1 listed number is not")
            );

            // Reading: the file, the quota, one page of issues, and the number that
            // is not among them as a pull request; nothing written.
            let log = calls(&dir);
            assert_eq!(log.len(), 4, "{log:?}");
            assert!(log[0].starts_with(
                "api --method GET repos/octo/demo/contents/docs/roadmap/roadmap.toml"
            ));
            assert!(
                log.iter()
                    .all(|c| !c.contains("POST") && !c.contains("PATCH"))
            );

            // The active area is open; its first open issue is marked next.
            let next = app
                .roadmap
                .rows
                .iter()
                .position(|r| *r == Row::Issue(0, 0, 4679))
                .unwrap();
            let text = |app: &App, i| -> String { crate::ui::roadmap_row_text(app, i) };
            assert!(text(&app, next).contains("← next"));
            assert!(text(&app, 0).contains("76%"));
            assert!(!text(&app, 2).contains("next"));
            app.panes[Section::Roadmap.index()].selected = 0;
            draw(&mut app);
            app.panes[Section::Roadmap.index()].selected = next;
            assert_eq!(app.current_key(), Some(crate::app::Key::RoadmapIssue(4679)));
            draw(&mut app);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_listed_pull_request_shows_its_state_and_counts() {
            for (state, done) in [("OPEN", 6), ("MERGED", 7), ("CLOSED", 7)] {
                let dir = fake(&format!("pull-{state}"), Some(SAMPLE));
                std::fs::write(dir.join("pulls.json"), pulls(Some(state)).to_string()).unwrap();
                let mut app = open_page(&dir, "docs/roadmap/roadmap.toml");
                let doc = app.roadmap.doc.clone().unwrap();
                let states = app.roadmap.states.clone().unwrap();
                let p = doc.progress(&doc.areas[1], &states);
                assert_eq!((p.done, p.core, p.unknown), (done, 7, 0), "{state}");
                assert_eq!(app.roadmap.note, None);
                let ids = doc.areas.iter().map(|a| a.id.clone());
                app.roadmap.expanded.extend(ids);
                app.rebuild_roadmap();
                let row = app
                    .roadmap
                    .rows
                    .iter()
                    .position(|r| matches!(r, Row::Issue(_, _, 5764)))
                    .unwrap();
                let text = crate::ui::roadmap_row_text(&app, row);
                assert!(text.contains("A pull request"), "{text}");
                assert!(text.contains("pull request"), "{text}");
                app.panes[Section::Roadmap.index()].selected = row;
                assert_eq!(app.current_key(), Some(crate::app::Key::RoadmapPull(5764)));
                draw(&mut app);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }

        #[test]
        fn a_number_that_is_nothing_does_not_hide_the_pull_requests_beside_it() {
            let text = SAMPLE.replacen("5764", "5764, 99999", 1);
            assert_ne!(text, SAMPLE);
            let dir = fake("mixed", Some(&text));
            std::fs::write(dir.join("pulls.json"), pulls(Some("MERGED")).to_string()).unwrap();
            // What GitHub answers; `gh` prints it and ends with 1.
            let reply = json!({"data": {"repository": {"p5764": {"number": 5764}, "p99999": null}},
                "errors": [{"type": "NOT_FOUND", "path": ["repository", "p99999"],
                    "message": "Could not resolve to a PullRequest with the number of 99999."}]});
            std::fs::write(dir.join("missing.json"), reply.to_string()).unwrap();
            let app = open_page(&dir, "docs/roadmap/roadmap.toml");
            let states = app.roadmap.states.clone().unwrap();
            assert!(states[&5764].is_pull && !states.contains_key(&99999));
            let note = app.roadmap.note.clone().unwrap();
            assert!(note.contains("1 listed number is not"), "{note}");
            // The file, the quota, the issues, and the pull requests twice.
            assert_eq!(calls(&dir).len(), 5);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn issues_stay_when_the_pull_requests_cannot_be_read() {
            let dir = fake("pulls-fail", Some(SAMPLE));
            std::fs::write(dir.join("pulls.err"), "gh: HTTP 502").unwrap();
            let app = open_page(&dir, "docs/roadmap/roadmap.toml");
            assert!(app.roadmap.states.clone().unwrap().contains_key(&5767));
            let note = app.roadmap.note.clone().unwrap();
            assert!(
                note.contains("HTTP 502") && note.contains("in part"),
                "{note}"
            );
            std::fs::remove_dir_all(dir).unwrap();
        }

        fn error_of(name: &str, file: Option<&str>, path: &str) -> String {
            let dir = fake(name, file);
            let mut app = open_page(&dir, path);
            draw(&mut app);
            assert!(app.roadmap.doc.is_none());
            let error = app.panes[Section::Roadmap.index()].error.clone();
            std::fs::remove_dir_all(dir).unwrap();
            error.expect("an error")
        }

        #[test]
        fn bad_and_missing_files_give_clear_messages() {
            let e = error_of("absent", None, "docs/roadmap.toml");
            assert!(e.contains("No file docs/roadmap.toml in octo/demo"), "{e}");
            let e = error_of("v2", Some("[roadmap]\nversion = 2\n"), "r.toml");
            assert!(
                e.contains("version 2") && e.contains("version 1 only"),
                "{e}"
            );
            let e = error_of("bad", Some("[roadmap]\nversion = 1\n[[area]\n"), "r.toml");
            assert!(e.contains("line 3"), "{e}");
            let e = error_of("local", None, "./no-such-roadmap-file.toml");
            assert!(e.contains("Could not read the roadmap file"), "{e}");
        }

        #[test]
        fn a_rate_limit_holds_every_call_until_the_back_off_ends() {
            let dir = fake("ratelimit", Some(SAMPLE));
            let limit = "gh: API rate limit exceeded for user (HTTP 403)";
            std::fs::write(dir.join("graphql.err"), limit).unwrap();
            let mut app = open_page(&dir, "docs/roadmap/roadmap.toml");
            assert!(app.roadmap.doc.is_some() && app.roadmap.states.is_none());
            assert!(app.roadmap.note.as_deref().unwrap().contains("rate limit"));
            assert!(app.auto_paused().unwrap().contains("rate limit"));
            // The second r, inside the back-off, sends nothing and keeps the rows.
            std::fs::remove_file(dir.join("calls.log")).unwrap();
            app.refresh();
            app.panes[Section::Roadmap.index()].loaded = false;
            wait_loaded(&mut app);
            assert!(calls(&dir).is_empty(), "{:?}", calls(&dir));
            assert!(app.roadmap.doc.is_some());
            assert!(app.roadmap.note.as_deref().unwrap().starts_with("Not read"));
            draw(&mut app);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn the_hourly_budget_is_checked_before_each_page() {
            // The file read is a call, so a budget of 1 is used up before any page.
            let dir = fake("budget", Some(SAMPLE));
            let app = open_page_with(&dir, "docs/roadmap/roadmap.toml", 1);
            let note = app.roadmap.note.clone().unwrap();
            assert!(note.contains("budget"), "{note}");
            assert!(calls(&dir).iter().all(|c| !c.contains("graphql")));
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_held_back_list_keeps_the_pages_it_read() {
            let dir = fake("pages", None);
            // Every page says there is another one.
            let mut page = issues();
            page["data"]["repository"]["items"]["pageInfo"] =
                json!({"hasNextPage": true, "endCursor": "c"});
            std::fs::write(dir.join("issues.json"), page.to_string()).unwrap();
            let gh = Gh::fake(dir.join("gh").to_str().unwrap());
            let wanted: HashSet<u64> = [4555, 5764, 1].into();
            let asked = std::cell::Cell::new(0);
            let hold = || {
                asked.set(asked.get() + 1);
                (asked.get() > 2).then(|| "hourly budget used up".to_string())
            };
            let read = gh.roadmap_issues(&wanted, 50, &hold).unwrap();
            assert_eq!(read.stopped.as_deref(), Some("hourly budget used up"));
            assert!(read.states.contains_key(&4555));
            let pages = calls(&dir).iter().filter(|c| c.contains("graphql")).count();
            assert_eq!(pages, 2);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn without_a_file_set_the_page_says_how_and_calls_nothing() {
            let dir = fake("unset", None);
            let mut app = crate::tests::app();
            app.gh = Gh::fake(dir.join("gh").to_str().unwrap());
            app.show_section(Section::Roadmap);
            let start = Instant::now();
            while !app.panes[Section::Roadmap.index()].loaded {
                app.receive();
                assert!(start.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(app.roadmap.unset);
            assert!(crate::ui::roadmap_empty_text(&app).contains("Roadmap file"));
            draw(&mut app);
            assert!(calls(&dir).is_empty());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn settings_are_kept_per_repository() {
        let app = crate::tests::app();
        let v = |p: &str, r: &str| vec![p.to_string(), r.to_string(), String::new()];
        let all = app.read_roadmap_fields(&v("docs/r.toml", "")).unwrap();
        assert_eq!(all["octo/demo"].path, "docs/r.toml");
        assert!(app.read_roadmap_fields(&v("x", "not a repo")).is_err());
        assert!(app.read_roadmap_fields(&v("", "")).unwrap().is_empty());
    }
}
