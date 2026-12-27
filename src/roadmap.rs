//! The roadmap file (`roadmap.toml`, version 1) and its percent rule: which issues of
//! an area are core, how far the area is, and which issue comes next.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

/// The only file version this board reads.
pub const VERSION: i64 = 1;
/// Labels that make an issue a core issue.
pub const CORE_LABELS: [&str; 4] = ["P1", "P2", "P3", "P4"];
/// An area with fewer core issues than this counts every listed issue.
pub const SMALL_AREA: usize = 10;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Roadmap {
    pub roadmap: Header,
    #[serde(rename = "area")]
    pub areas: Vec<Area>,
    pub close: Vec<Close>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Header {
    pub version: i64,
    /// A string or a TOML date.
    pub updated: Option<toml::Value>,
    pub rule: String,
    pub open_areas: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Area {
    pub id: String,
    pub name: String,
    pub order: i64,
    /// `active`, `next` or `later`.
    pub status: String,
    pub target_percent: u32,
    pub labels: Vec<String>,
    pub summary: String,
    pub why_here: String,
    pub exit_criteria: Vec<String>,
    #[serde(rename = "milestone")]
    pub milestones: Vec<Milestone>,
    pub parked: Vec<Parked>,
}

impl Default for Area {
    fn default() -> Self {
        Area {
            id: String::new(),
            name: String::new(),
            order: 0,
            status: String::new(),
            // The rule is named after it.
            target_percent: 80,
            labels: Vec::new(),
            summary: String::new(),
            why_here: String::new(),
            exit_criteria: Vec::new(),
            milestones: Vec::new(),
            parked: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Milestone {
    pub id: String,
    pub name: String,
    pub goal: String,
    /// In work order.
    pub issues: Vec<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Parked {
    pub issues: Vec<u64>,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Close {
    pub issue: u64,
    /// Zero when the issue is not a duplicate.
    pub duplicate_of: u64,
    pub reason: String,
}

/// What GitHub says about one listed issue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IssueInfo {
    pub number: u64,
    /// A pull request that the file lists itself.
    pub is_pull: bool,
    pub title: String,
    pub open: bool,
    pub labels: Vec<String>,
    /// Pull requests that close it: number and state (`OPEN`, `MERGED`, `CLOSED`).
    pub pulls: Vec<(u64, String)>,
}

impl IssueInfo {
    pub fn has_label(&self, name: &str) -> bool {
        self.labels.iter().any(|l| l.eq_ignore_ascii_case(name))
    }

    /// The first of P1 … P4 that it carries.
    pub fn priority(&self) -> Option<&'static str> {
        CORE_LABELS.into_iter().find(|p| self.has_label(p))
    }
}

pub type States = HashMap<u64, IssueInfo>;

/// The 1-based line of a byte offset.
fn line_of(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text.as_bytes()[..end]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn describe(text: &str, e: &toml::de::Error) -> String {
    let message = e.message().trim();
    match e.span() {
        Some(span) => format!("line {}: {message}", line_of(text, span.start)),
        None => message.to_string(),
    }
}

/// Reads a roadmap file. Unknown keys are ignored; a newer version is refused.
pub fn parse(text: &str) -> Result<Roadmap, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Probe {
        roadmap: Option<ProbeHeader>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ProbeHeader {
        version: Option<i64>,
    }
    // The version is read first, so that a newer layout is refused, not misread.
    let probe: Probe = toml::from_str(text).map_err(|e| describe(text, &e))?;
    match probe.roadmap.and_then(|h| h.version) {
        None => return Err("the file has no [roadmap] table with a version".into()),
        Some(v) if v > VERSION => {
            return Err(format!(
                "this is roadmap version {v}; this board reads version {VERSION} only. \
                 A newer issues-board may read it."
            ));
        }
        Some(v) if v < VERSION => return Err(format!("roadmap version {v} is not valid")),
        Some(_) => {}
    }
    let mut doc: Roadmap = toml::from_str(text).map_err(|e| describe(text, &e))?;
    doc.areas.sort_by_key(|a| a.order);
    Ok(doc)
}

impl Roadmap {
    /// The `updated` date as written.
    pub fn updated(&self) -> String {
        match &self.roadmap.updated {
            Some(toml::Value::String(s)) => s.clone(),
            Some(toml::Value::Datetime(d)) => d.to_string(),
            _ => String::new(),
        }
    }

    /// Issues that never count for an area: its parked ones and every `close` entry.
    pub fn excluded(&self, area: &Area) -> HashSet<u64> {
        area.parked
            .iter()
            .flat_map(|p| p.issues.iter().copied())
            .chain(self.close.iter().map(|c| c.issue))
            .collect()
    }

    /// The `close` entry of an issue, if it has one.
    pub fn closing(&self, number: u64) -> Option<&Close> {
        self.close.iter().find(|c| c.issue == number)
    }

    /// How far an area is, by the percent rule.
    pub fn progress(&self, area: &Area, states: &States) -> Progress {
        let skip = self.excluded(area);
        let mut seen = HashSet::new();
        let listed: Vec<u64> = area
            .milestones
            .iter()
            .flat_map(|m| m.issues.iter().copied())
            .filter(|n| !skip.contains(n) && seen.insert(*n))
            .collect();
        let prioritized: Vec<u64> = listed
            .iter()
            .copied()
            .filter(|n| states.get(n).is_some_and(|i| i.priority().is_some()))
            .collect();
        let every_listed = prioritized.len() < SMALL_AREA;
        let core = if every_listed { listed } else { prioritized };
        let done = core
            .iter()
            .filter(|n| states.get(n).is_some_and(|i| !i.open))
            .count();
        let percent = (done * 100).checked_div(core.len()).unwrap_or(0) as u32;
        let mut named = HashSet::new();
        let open_p1: Vec<u64> = area
            .milestones
            .iter()
            .flat_map(|m| m.issues.iter())
            .filter_map(|n| states.get(n))
            .filter(|i| i.open && i.has_label("P1") && named.insert(i.number))
            .map(|i| i.number)
            .collect();
        let unknown = core.iter().filter(|n| !states.contains_key(n)).count();
        Progress {
            core: core.len(),
            done,
            percent,
            every_listed,
            open_p1,
            unknown,
        }
    }

    /// The first open issue of the first unfinished milestone of an area.
    /// Parked issues and `close` entries are not worked, so they are skipped.
    pub fn next_issue(&self, area: &Area, states: &States) -> Option<u64> {
        let skip = self.excluded(area);
        area.milestones
            .iter()
            .flat_map(|m| m.issues.iter().copied())
            .find(|n| !skip.contains(n) && states.get(n).is_some_and(|i| i.open))
    }

    /// Every issue listed in a milestone, for reading their states.
    pub fn numbers(&self) -> HashSet<u64> {
        self.areas
            .iter()
            .flat_map(|a| a.milestones.iter().flat_map(|m| m.issues.iter()))
            .copied()
            .filter(|&n| n > 0)
            .collect()
    }
}

impl Area {
    pub fn is_active(&self) -> bool {
        self.status.eq_ignore_ascii_case("active")
    }
}

/// An area's standing under the percent rule.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress {
    /// Core issues, and how many of them are closed.
    pub core: usize,
    pub done: usize,
    /// `done / core x 100`, rounded down; zero without core issues.
    pub percent: u32,
    /// True when fewer than 10 listed issues carry a priority, so all count.
    pub every_listed: bool,
    /// Open P1 issues listed in the milestones.
    pub open_p1: Vec<u64>,
    /// Core issues GitHub did not report (a pull request, or no access).
    pub unknown: usize,
}

impl Progress {
    /// Part 1 of the rule: the percent has reached the target.
    pub fn target_met(&self, area: &Area) -> bool {
        self.core > 0 && self.percent >= area.target_percent
    }

    /// Part 2 of the rule: no open P1 is listed in the milestones.
    pub fn no_open_p1(&self) -> bool {
        self.open_p1.is_empty()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A trimmed copy of a real roadmap file.
    pub const SAMPLE: &str = include_str!("../testdata/roadmap.toml");

    pub fn info(number: u64, open: bool, labels: &[&str]) -> IssueInfo {
        IssueInfo {
            number,
            is_pull: false,
            title: format!("Issue {number}"),
            open,
            labels: labels.iter().map(|s| s.to_string()).collect(),
            pulls: Vec::new(),
        }
    }

    fn states(list: Vec<IssueInfo>) -> States {
        list.into_iter().map(|i| (i.number, i)).collect()
    }

    const SMALL: &str = r#"
[roadmap]
version = 1
rule = "r"
something_new = "ignored"

[[area]]
id = "b"
name = "Second"
order = 2
status = "next"
target_percent = 50

[[area.milestone]]
id = "b1"
issues = [10, 11, 12, 13]

[[area]]
id = "a"
name = "First"
order = 1
status = "active"
target_percent = 80

[[area.milestone]]
id = "a1"
issues = [1, 2, 3]

[[area.milestone]]
id = "a2"
issues = [4, 5, 6, 7]

[[area.milestone]]
id = "a3"
issues = [8, 6]

[[area.parked]]
issues = [3]
reason = "later"

[[close]]
issue = 5
duplicate_of = 1
reason = "dup"
"#;

    #[test]
    fn reads_the_sample_in_order() {
        let doc = parse(SAMPLE).unwrap();
        assert_eq!(doc.roadmap.version, 1);
        assert_eq!(doc.updated(), "2026-12-06");
        assert!(doc.roadmap.rule.starts_with("Core issues"));
        let ids: Vec<&str> = doc.areas.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["pathkernel-2d", "post-core"]);
        let first = &doc.areas[0];
        assert!(first.is_active());
        assert_eq!(first.milestones.len(), 2);
        assert_eq!(first.parked.len(), 2);
        assert_eq!(first.exit_criteria.len(), 7);
        assert_eq!(doc.close.len(), 2);
        assert_eq!(doc.numbers().len(), 12 + 4 + 4 + 3);
        assert!(!doc.numbers().contains(&4670));
    }

    #[test]
    fn areas_follow_their_order_and_unknown_keys_are_ignored() {
        let doc = parse(SMALL).unwrap();
        let ids: Vec<&str> = doc.areas.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn bad_files_are_refused_with_a_reason() {
        let err = parse("[roadmap]\nversion = 1\n\n[[area]]\nid = \n").unwrap_err();
        assert!(err.starts_with("line 5:"), "{err}");
        let err = parse("[roadmap]\nversion = 1\n[[area]]\norder = \"first\"\n").unwrap_err();
        assert!(err.starts_with("line 4:"), "{err}");
        let err = parse("[roadmap]\nversion = 2\n[[area]]\nid = 7\n").unwrap_err();
        assert!(err.contains("version 2"), "{err}");
        assert!(parse("").unwrap_err().contains("no [roadmap]"));
        assert!(parse("[roadmap]\nversion = 0\n").is_err());
    }

    #[test]
    fn parked_and_closed_issues_are_never_core() {
        let doc = parse(SMALL).unwrap();
        let a = &doc.areas[0];
        // Fewer than 10 carry a priority, so every listed issue counts, except the
        // parked 3 and the closed-as-duplicate 5.
        let s = states(vec![
            info(1, false, &["P2"]),
            info(2, true, &[]),
            info(3, false, &[]),
            info(4, false, &[]),
            info(5, false, &[]),
            info(6, true, &["P1"]),
            info(7, true, &[]),
            info(8, false, &[]),
        ]);
        let p = doc.progress(a, &s);
        assert!(p.every_listed);
        assert_eq!((p.done, p.core, p.percent), (3, 6, 50));
        // 6 is listed in two milestones and named once.
        assert_eq!(p.open_p1, [6]);
        assert!(!p.target_met(a));
        assert!(!p.no_open_p1());
        assert_eq!(doc.next_issue(a, &s), Some(2));
    }

    #[test]
    fn ten_prioritized_issues_make_only_those_core() {
        let mut text = String::from("[roadmap]\nversion = 1\n[[area]]\nid = \"x\"\n");
        text.push_str("target_percent = 80\n[[area.milestone]]\nissues = [");
        text.push_str(
            &(1..=14)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
        text.push_str("]\n");
        let doc = parse(&text).unwrap();
        let area = &doc.areas[0];
        // 1-10 carry P3, 9 of them are closed; 11-14 are open and unlabelled.
        let mut list: Vec<IssueInfo> = (1..=10).map(|n| info(n, n == 10, &["P3"])).collect();
        list.extend((11..=14).map(|n| info(n, true, &["bug"])));
        let s = states(list);
        let p = doc.progress(area, &s);
        assert!(!p.every_listed);
        assert_eq!((p.done, p.core, p.percent), (9, 10, 90));
        assert!(p.target_met(area) && p.no_open_p1());
        // With one priority fewer, all 14 count: 9 of 14 is 64 %, rounded down.
        let mut s = s;
        s.insert(1, info(1, false, &[]));
        let p = doc.progress(area, &s);
        assert!(p.every_listed);
        assert_eq!((p.done, p.core, p.percent), (9, 14, 64));
        s.insert(2, info(2, true, &[]));
        assert_eq!(doc.progress(area, &s).percent, 57);
        assert_eq!(doc.next_issue(area, &s), Some(2));
    }

    #[test]
    fn the_target_needs_core_issues_and_the_percent() {
        let area = Area {
            target_percent: 80,
            ..Default::default()
        };
        let p = |core, percent| Progress {
            core,
            percent,
            ..Default::default()
        };
        assert!(p(5, 80).target_met(&area));
        assert!(!p(5, 79).target_met(&area));
        assert!(!p(0, 0).target_met(&area));
    }
}
