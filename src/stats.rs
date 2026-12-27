//! Statistics computed from a snapshot of issues and pull requests. No I/O here.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::gh::Run;

pub const DAY: i64 = 86400;
/// Selectable reporting periods, in days. The longest is what gets fetched.
pub const WINDOWS: [i64; 3] = [7, 30, 90];
/// Open items untouched for this long count as stale.
pub const STALE_DAYS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Open,
    /// An issue closed as completed.
    Done,
    Merged,
    /// An issue closed as not planned, or a pull request closed unmerged.
    Dropped,
}

#[derive(Debug, Clone, Default)]
pub struct Item {
    pub pull: bool,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: State,
    pub draft: bool,
    pub bot: bool,
    pub author: String,
    pub association: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub closer: Option<String>,
    pub reviewers: Vec<String>,
    /// GitHub's `MERGEABLE`, `CONFLICTING` or `UNKNOWN`.
    pub mergeable: String,
    /// The review decision, empty when the branch requires none.
    pub decision: String,
    /// Combined state of the checks on the latest commit, empty without checks.
    pub checks: String,
    pub requested: Vec<String>,
    /// The latest review of each reviewer.
    pub verdicts: Vec<Verdict>,
    /// Issues this pull request will close.
    pub closes: Vec<u64>,
    pub created: i64,
    pub updated: i64,
    pub closed: Option<i64>,
    pub first_response: Option<i64>,
    pub first_review: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct Verdict {
    pub by: String,
    pub state: String,
    pub at: i64,
}

/// What is happening right now.
#[derive(Debug, Default)]
pub struct Live {
    pub pulls: Vec<Item>,
    pub runs: Vec<Run>,
    pub runs_error: Option<String>,
    pub viewer: String,
    pub fetched: i64,
    pub cut: bool,
}

/// Where an open pull request stands, in the order the lists are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    Approved,
    NeedsReview,
    ChangesRequested,
    Failing,
    Conflicts,
    Draft,
}

impl Readiness {
    pub const ALL: [Readiness; 7] = [
        Readiness::Ready,
        Readiness::Approved,
        Readiness::NeedsReview,
        Readiness::ChangesRequested,
        Readiness::Failing,
        Readiness::Conflicts,
        Readiness::Draft,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Readiness::Ready => "Ready to merge",
            Readiness::Approved => "Approved, waiting on checks or GitHub",
            Readiness::NeedsReview => "Needs review",
            Readiness::ChangesRequested => "Changes requested",
            Readiness::Failing => "Checks failing",
            Readiness::Conflicts => "Merge conflicts",
            Readiness::Draft => "Drafts",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    #[default]
    Priority,
    Oldest,
    Updated,
    Label,
}

impl Order {
    pub fn next(self) -> Order {
        match self {
            Order::Priority => Order::Oldest,
            Order::Oldest => Order::Updated,
            Order::Updated => Order::Label,
            Order::Label => Order::Priority,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Order::Priority => "priority",
            Order::Oldest => "oldest",
            Order::Updated => "recently updated",
            Order::Label => "label",
        }
    }

    pub fn sort(self, items: &mut [&Item]) {
        let urgency = |i: &Item| (i.rank().unwrap_or(u8::MAX), i.created);
        match self {
            Order::Priority => items.sort_by_key(|i| urgency(i)),
            Order::Oldest => items.sort_by_key(|i| i.created),
            Order::Updated => items.sort_by_key(|i| std::cmp::Reverse(i.updated)),
            // By the alphabetically first label; unlabelled items come last.
            Order::Label => items.sort_by_cached_key(|i| {
                let first = i.labels.iter().map(|l| l.to_lowercase()).min();
                (first.is_none(), first, urgency(i))
            }),
        }
    }
}

impl Item {
    pub fn readiness(&self) -> Readiness {
        let approved = self.decision == "APPROVED"
            || (self.decision.is_empty() && self.verdicts.iter().any(|v| v.state == "APPROVED"));
        let objected = self.decision == "CHANGES_REQUESTED"
            || self.verdicts.iter().any(|v| v.state == "CHANGES_REQUESTED");
        if self.draft {
            Readiness::Draft
        } else if self.mergeable == "CONFLICTING" {
            Readiness::Conflicts
        } else if objected {
            Readiness::ChangesRequested
        } else if matches!(self.checks.as_str(), "FAILURE" | "ERROR") {
            Readiness::Failing
        } else if !approved {
            Readiness::NeedsReview
        } else if self.mergeable == "MERGEABLE" && matches!(self.checks.as_str(), "" | "SUCCESS") {
            Readiness::Ready
        } else {
            Readiness::Approved
        }
    }
}

#[derive(Debug, Default)]
pub struct Snapshot {
    pub items: Vec<Item>,
    /// Closed items are complete back to this time.
    pub since: i64,
    /// Too many open items to fetch them all.
    pub open_cut: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Everyone,
    Team,
    Contributors,
    External,
    Bots,
}

impl Audience {
    pub const ALL: [Audience; 5] = [
        Audience::Everyone,
        Audience::Team,
        Audience::Contributors,
        Audience::External,
        Audience::Bots,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Audience::Everyone => "everyone",
            Audience::Team => "team",
            Audience::Contributors => "contributors",
            Audience::External => "external",
            Audience::Bots => "bots",
        }
    }
}

impl Item {
    /// How the author relates to the repository.
    pub fn audience(&self) -> Audience {
        if self.bot {
            return Audience::Bots;
        }
        match self.association.as_str() {
            "OWNER" | "MEMBER" | "COLLABORATOR" => Audience::Team,
            "CONTRIBUTOR" => Audience::Contributors,
            _ => Audience::External,
        }
    }

    /// The most urgent priority among the labels, 0 to 9.
    pub fn priority(&self) -> Option<u8> {
        self.labels.iter().filter_map(|l| priority_of(l)).min()
    }

    /// The priority, or [`PAUSED`] for an item with only a `P?` label. For ordering
    /// and display; a paused item has no real priority and stays in triage.
    pub fn rank(&self) -> Option<u8> {
        self.priority()
            .or_else(|| self.labels.iter().any(|l| is_paused(l)).then_some(PAUSED))
    }

    fn blocked(&self) -> bool {
        self.labels.iter().any(|l| is_blocked(l))
    }
}

/// The rank of a paused item: after every real priority, before none.
pub const PAUSED: u8 = 10;

/// Names a rank: `P1`, or `P?` for a paused item.
pub fn rank_name(rank: u8) -> String {
    if rank == PAUSED {
        "P?".into()
    } else {
        format!("P{rank}")
    }
}

/// A label that puts an item on the Blocked column.
pub fn is_blocked(label: &str) -> bool {
    let l = label.to_lowercase();
    l.contains("blocked") || l.contains("on hold") || l.contains("on-hold")
}

/// Reads the paused priority `P?`, also as `priority: p?`, `prio/P?` or `priority-?`.
pub fn is_paused(label: &str) -> bool {
    let mut after_keyword = false;
    for word in label
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '?')
        .filter(|w| !w.is_empty())
    {
        let word = word.to_ascii_lowercase();
        if word == "p?" || (after_keyword && word == "?") {
            return true;
        }
        after_keyword = word == "priority" || word == "prio";
    }
    false
}

/// Reads `P1`, `priority: p2`, `prio/P3`, `priority-1` and similar.
pub fn priority_of(label: &str) -> Option<u8> {
    let mut after_keyword = false;
    for word in label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let word = word.to_ascii_lowercase();
        let digit = match word.strip_prefix('p') {
            Some(rest) if rest.len() == 1 => rest,
            _ if after_keyword => &word,
            _ => "",
        };
        if let [d @ b'0'..=b'9'] = digit.as_bytes() {
            return Some(d - b'0');
        }
        after_keyword = word == "priority" || word == "prio";
    }
    None
}

#[derive(Debug, Clone)]
pub struct Filter {
    pub audience: Audience,
    pub person: Option<String>,
    pub label: Option<String>,
    /// Index into [`WINDOWS`].
    pub window: usize,
    pub order: Order,
}

impl Default for Filter {
    fn default() -> Self {
        Filter {
            audience: Audience::Everyone,
            person: None,
            label: None,
            window: 1,
            order: Order::Priority,
        }
    }
}

impl Filter {
    pub fn days(&self) -> i64 {
        WINDOWS[self.window % WINDOWS.len()]
    }

    pub fn accepts(&self, i: &Item) -> bool {
        (self.audience == Audience::Everyone || i.audience() == self.audience)
            && self.label.as_ref().is_none_or(|l| i.labels.contains(l))
            && self.person.as_ref().is_none_or(|p| {
                i.author == *p
                    || i.assignees.contains(p)
                    || i.requested.contains(p)
                    || i.closer.as_ref() == Some(p)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Triage,
    Backlog,
    InProgress,
    InReview,
    Blocked,
    Done,
}

impl Column {
    pub const ALL: [Column; 6] = [
        Column::Triage,
        Column::Backlog,
        Column::InProgress,
        Column::InReview,
        Column::Blocked,
        Column::Done,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Column::Triage => "Triage",
            Column::Backlog => "Backlog",
            Column::InProgress => "In progress",
            Column::InReview => "In review",
            Column::Blocked => "Blocked",
            Column::Done => "Done",
        }
    }
}

/// The middle and the 90th percentile of some durations in seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spread {
    pub count: usize,
    pub median: Option<i64>,
    pub p90: Option<i64>,
}

pub fn spread(values: impl Iterator<Item = i64>) -> Spread {
    let mut v: Vec<i64> = values.map(|x| x.max(0)).collect();
    v.sort_unstable();
    let n = v.len();
    let median = if n == 0 {
        None
    } else {
        Some((v[(n - 1) / 2] + v[n / 2]) / 2)
    };
    // Nearest-rank percentile.
    let p90 = (n > 0).then(|| v[(n * 9).div_ceil(10) - 1]);
    Spread {
        count: n,
        median,
        p90,
    }
}

/// A filtered view of a snapshot over one reporting period.
pub struct View<'a> {
    pub items: Vec<&'a Item>,
    pub now: i64,
    pub from: i64,
    order: Order,
    /// Open issue number to the open pull requests that will close it.
    links: HashMap<u64, Vec<&'a Item>>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Counts {
    pub open_issues: usize,
    pub open_pulls: usize,
    pub opened_issues: usize,
    pub closed_issues: usize,
    pub dropped_issues: usize,
    pub opened_pulls: usize,
    pub merged_pulls: usize,
    pub dropped_pulls: usize,
    pub stale: usize,
    pub unanswered: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Person {
    pub login: String,
    pub issues_closed: usize,
    pub merges: usize,
    pub authored_merged: usize,
    pub opened: usize,
    pub reviewed: usize,
    pub assigned_open: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Tag {
    pub name: String,
    pub open_issues: usize,
    pub open_pulls: usize,
    pub finished: usize,
    pub time_to_close: Spread,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Week {
    /// Days before now at which the week ends.
    pub ends_ago: i64,
    pub opened: usize,
    pub closed: usize,
    pub merged: usize,
}

impl<'a> View<'a> {
    pub fn new(snapshot: &'a Snapshot, filter: &Filter, now: i64) -> Self {
        // Links come from all pull requests, so filtering cannot move a card.
        let mut links: HashMap<u64, Vec<&Item>> = HashMap::new();
        for p in snapshot
            .items
            .iter()
            .filter(|i| i.pull && i.state == State::Open)
        {
            for n in &p.closes {
                links.entry(*n).or_default().push(p);
            }
        }
        View {
            items: snapshot
                .items
                .iter()
                .filter(|i| filter.accepts(i))
                .collect(),
            now,
            order: filter.order,
            from: now - filter.days() * DAY,
            links,
        }
    }

    fn recent(&self, t: i64) -> bool {
        t >= self.from
    }

    pub fn finished(&self, i: &Item) -> bool {
        matches!(i.state, State::Done | State::Merged) && i.closed.is_some_and(|t| self.recent(t))
    }

    pub fn stale(&self, i: &Item) -> bool {
        i.state == State::Open && i.updated < self.now - STALE_DAYS * DAY
    }

    /// Open, written by a person, and nobody else has replied.
    pub fn unanswered(&self, i: &Item) -> bool {
        i.state == State::Open && !i.bot && !i.draft && i.first_response.is_none()
    }

    pub fn counts<'b>(&self, items: impl Iterator<Item = &'b Item>) -> Counts {
        let mut c = Counts::default();
        for i in items {
            let open = i.state == State::Open;
            let opened = self.recent(i.created);
            let ended = i.closed.is_some_and(|t| self.recent(t)) && !open;
            if i.pull {
                c.open_pulls += open as usize;
                c.opened_pulls += opened as usize;
                c.merged_pulls += (ended && i.state == State::Merged) as usize;
                c.dropped_pulls += (ended && i.state == State::Dropped) as usize;
            } else {
                c.open_issues += open as usize;
                c.opened_issues += opened as usize;
                c.closed_issues += (ended && i.state == State::Done) as usize;
                c.dropped_issues += (ended && i.state == State::Dropped) as usize;
            }
            c.stale += self.stale(i) as usize;
            c.unanswered += self.unanswered(i) as usize;
        }
        c
    }

    /// Where an item sits on the board, if it belongs there.
    pub fn column(&self, i: &Item) -> Option<Column> {
        if i.state != State::Open {
            return self.finished(i).then_some(Column::Done);
        }
        let linked = self.links.get(&i.number).filter(|_| !i.pull);
        Some(if i.blocked() {
            Column::Blocked
        } else if i.pull {
            if i.draft {
                Column::InProgress
            } else {
                Column::InReview
            }
        } else if linked.is_some_and(|l| l.iter().any(|p| !p.draft)) {
            Column::InReview
        } else if linked.is_some() || !i.assignees.is_empty() {
            Column::InProgress
        } else if i.priority().is_some() {
            Column::Backlog
        } else {
            Column::Triage
        })
    }

    /// Cards per column. A pull request is folded into an issue it closes when that
    /// issue is on the board too.
    pub fn board(&self) -> [Vec<&'a Item>; 6] {
        let shown: HashSet<u64> = self
            .items
            .iter()
            .filter(|i| !i.pull && self.column(i).is_some())
            .map(|i| i.number)
            .collect();
        let mut board: [Vec<&Item>; 6] = Default::default();
        for &i in &self.items {
            if i.pull && i.closes.iter().any(|n| shown.contains(n)) {
                continue;
            }
            if let Some(c) = self.column(i) {
                board[c as usize].push(i);
            }
        }
        for (index, cards) in board.iter_mut().enumerate() {
            if index == Column::Done as usize {
                cards.sort_by_key(|i| std::cmp::Reverse(i.closed));
            } else {
                self.order.sort(cards);
            }
        }
        board
    }

    pub fn time_to_close(&self, pull: bool) -> Spread {
        spread(
            self.items
                .iter()
                .filter(|i| i.pull == pull && self.finished(i))
                .filter_map(|i| Some(i.closed? - i.created)),
        )
    }

    /// Time to the first reply, for items opened in the period.
    pub fn response_time<'b>(&self, items: impl Iterator<Item = &'b Item>) -> Spread {
        spread(
            items
                .filter(|i| !i.bot && self.recent(i.created))
                .filter_map(|i| Some(i.first_response? - i.created)),
        )
    }

    pub fn review_time(&self) -> Spread {
        spread(
            self.items
                .iter()
                .filter(|i| i.pull && !i.bot && self.recent(i.created))
                .filter_map(|i| Some(i.first_review? - i.created)),
        )
    }

    /// Whole weeks, oldest first.
    pub fn weeks(&self) -> Vec<Week> {
        let count = ((self.now - self.from) / (7 * DAY)).max(1);
        (0..count)
            .rev()
            .map(|back| {
                let end = self.now - back * 7 * DAY;
                let within = |t: i64| t > end - 7 * DAY && t <= end;
                let mut w = Week {
                    ends_ago: back * 7,
                    ..Default::default()
                };
                for i in &self.items {
                    let closed = i.closed.is_some_and(within);
                    w.opened += within(i.created) as usize;
                    w.closed += (closed && !i.pull && i.state == State::Done) as usize;
                    w.merged += (closed && i.state == State::Merged) as usize;
                }
                w
            })
            .collect()
    }

    pub fn people(&self) -> Vec<Person> {
        let mut map: BTreeMap<&str, Person> = BTreeMap::new();
        macro_rules! of {
            ($login:expr) => {
                map.entry($login.as_str()).or_insert_with(|| Person {
                    login: $login.clone(),
                    ..Default::default()
                })
            };
        }
        for &i in &self.items {
            let ended = i.closed.is_some_and(|t| self.recent(t));
            if let Some(closer) = &i.closer {
                if ended && i.state == State::Done {
                    of!(closer).issues_closed += 1;
                }
                if ended && i.state == State::Merged {
                    of!(closer).merges += 1;
                }
            }
            if !i.author.is_empty() {
                if ended && i.state == State::Merged {
                    of!(i.author).authored_merged += 1;
                }
                if self.recent(i.created) {
                    of!(i.author).opened += 1;
                }
            }
            if i.pull && self.recent(i.updated) {
                for r in &i.reviewers {
                    of!(r).reviewed += 1;
                }
            }
            if i.state == State::Open {
                for a in &i.assignees {
                    of!(a).assigned_open += 1;
                }
            }
        }
        let mut people: Vec<Person> = map.into_values().collect();
        people.sort_by_key(|p| {
            std::cmp::Reverse((
                p.issues_closed + p.merges,
                p.authored_merged,
                p.reviewed,
                p.assigned_open,
                p.opened,
            ))
        });
        people
    }

    pub fn tags(&self) -> Vec<Tag> {
        let mut map: BTreeMap<&str, Vec<&Item>> = BTreeMap::new();
        for &i in &self.items {
            for l in &i.labels {
                map.entry(l).or_default().push(i);
            }
        }
        let mut tags: Vec<Tag> = map
            .into_iter()
            .map(|(name, items)| {
                let open = |pull| {
                    items
                        .iter()
                        .filter(|i| i.pull == pull && i.state == State::Open)
                        .count()
                };
                Tag {
                    name: name.to_string(),
                    open_issues: open(false),
                    open_pulls: open(true),
                    finished: items.iter().filter(|i| self.finished(i)).count(),
                    time_to_close: spread(
                        items
                            .iter()
                            .filter(|i| self.finished(i))
                            .filter_map(|i| Some(i.closed? - i.created)),
                    ),
                }
            })
            .filter(|t| t.open_issues + t.open_pulls + t.finished > 0)
            .collect();
        tags.sort_by_key(|t| std::cmp::Reverse((t.open_issues + t.open_pulls, t.finished)));
        tags
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Act,
    Watch,
    Good,
}

#[derive(Debug, Clone)]
pub struct Insight {
    pub severity: Severity,
    pub text: String,
}

/// Days an outside author may wait before it is pointed out.
const REPLY_DAYS: i64 = 2;
/// Days a pull request may wait for its first review before it is pointed out.
const REVIEW_DAYS: i64 = 7;

impl View<'_> {
    /// Issues completed and pull requests merged between two times.
    fn delivered(&self, from: i64, to: i64) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i.state, State::Done | State::Merged))
            .filter(|i| i.closed.is_some_and(|t| t >= from && t < to))
            .count()
    }

    /// Delivery in this period and the one before, if history reaches back that far.
    pub fn trend(&self, history_since: i64) -> Option<(usize, usize)> {
        let length = self.now - self.from;
        let before = self.from - length;
        (before >= history_since).then(|| {
            (
                self.delivered(self.from, self.now + 1),
                self.delivered(before, self.from),
            )
        })
    }

    /// Plain-language observations, most pressing first. Each is a simple rule
    /// over the figures shown elsewhere in the window.
    pub fn insights(&self, history_since: i64) -> Vec<Insight> {
        use Severity::*;
        let mut out = Vec::new();
        let mut add = |severity, text: String| out.push(Insight { severity, text });
        let open: Vec<&Item> = self
            .items
            .iter()
            .copied()
            .filter(|i| i.state == State::Open)
            .collect();
        let count = |f: &dyn Fn(&Item) -> bool| open.iter().filter(|i| f(i)).count();

        let idle = count(&|i| {
            i.priority().is_some_and(|p| p <= 2)
                && matches!(self.column(i), Some(Column::Triage | Column::Backlog))
        });
        if idle > 0 {
            add(
                Act,
                format!("{idle} urgent (P0-P2) item(s) have nobody working on them."),
            );
        }
        let waiting = count(&|i| {
            matches!(i.audience(), Audience::External | Audience::Contributors)
                && self.unanswered(i)
                && i.created < self.now - REPLY_DAYS * DAY
        });
        if waiting > 0 {
            add(
                Act,
                format!(
                    "{waiting} item(s) from outside the team have had no reply for over {REPLY_DAYS} days (see Community)."
                ),
            );
        }
        let unreviewed = count(&|i| {
            i.pull
                && !i.draft
                && !i.bot
                && i.first_review.is_none()
                && i.created < self.now - REVIEW_DAYS * DAY
        });
        if unreviewed > 0 {
            add(
                Act,
                format!(
                    "{unreviewed} pull request(s) have waited over {REVIEW_DAYS} days for a first review."
                ),
            );
        }

        let c = self.counts(self.items.iter().copied());
        let (opened, closed) = (c.opened_issues, c.closed_issues + c.dropped_issues);
        if opened > closed + closed / 5 + 2 {
            add(
                Watch,
                format!("The issue backlog is growing: {opened} opened against {closed} closed."),
            );
        } else if closed > opened {
            add(
                Good,
                format!("The issue backlog shrank: {closed} closed against {opened} opened."),
            );
        }
        if let Some((now, before)) = self.trend(history_since) {
            if before >= 5 && now * 4 < before * 3 {
                add(
                    Watch,
                    format!("Delivery slowed: {now} completed or merged, down from {before}."),
                );
            } else if now >= 5 && now * 4 > before * 5 {
                add(
                    Good,
                    format!("Delivery picked up: {now} completed or merged, up from {before}."),
                );
            }
        }
        let issues = count(&|i| !i.pull);
        let untriaged = count(&|i| !i.pull && self.column(i) == Some(Column::Triage));
        if issues >= 5 && untriaged * 10 > issues * 3 {
            add(
                Watch,
                format!(
                    "{untriaged} of {issues} open issues ({}%) have no priority or owner.",
                    untriaged * 100 / issues
                ),
            );
        }
        if !open.is_empty() && c.stale * 4 > open.len() {
            add(
                Watch,
                format!(
                    "{}% of open items have not been touched in {STALE_DAYS} days.",
                    c.stale * 100 / open.len()
                ),
            );
        }
        let blocked = count(&|i| i.blocked());
        if blocked > 0 {
            add(
                Watch,
                format!("{blocked} open item(s) are blocked or on hold."),
            );
        }
        let people = self.people();
        let total: usize = people.iter().map(|p| p.issues_closed + p.merges).sum();
        if let Some(top) = people.first() {
            let share = top.issues_closed + top.merges;
            if total >= 10 && share * 2 > total {
                add(
                    Watch,
                    format!(
                        "{} did {}% of all closing and merging: a single point of failure.",
                        top.login,
                        share * 100 / total
                    ),
                );
            }
        }
        let merge_time = |outside: bool| {
            spread(
                self.items
                    .iter()
                    .filter(|i| i.pull && !i.bot && self.finished(i))
                    .filter(|i| (i.audience() != Audience::Team) == outside)
                    .filter_map(|i| Some(i.closed? - i.created)),
            )
        };
        let (team, outside) = (merge_time(false), merge_time(true));
        if let (Some(t), Some(o)) = (team.median, outside.median)
            && team.count >= 3
            && outside.count >= 3
            && o > t * 2
            && o - t > DAY
        {
            add(
                Watch,
                format!(
                    "Outside pull requests take {} days to merge, the team's {}.",
                    (o + DAY / 2) / DAY,
                    (t + DAY / 2) / DAY
                ),
            );
        }
        out.sort_by_key(|i| i.severity);
        out
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 of a calendar date (Howard Hinnant's algorithm).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// Seconds since the epoch of a `2024-01-31T12:00:00Z` timestamp.
pub fn epoch(stamp: &str) -> Option<i64> {
    let n = |a: usize, b: usize| stamp.get(a..b)?.parse::<i64>().ok();
    Some(
        days(n(0, 4)?, n(5, 7)?, n(8, 10)?) * DAY
            + n(11, 13)? * 3600
            + n(14, 16)? * 60
            + n(17, 19)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1000 * DAY;

    fn item(number: u64, pull: bool, state: State) -> Item {
        Item {
            number,
            pull,
            state,
            author: "ann".into(),
            association: "NONE".into(),
            created: NOW - 10 * DAY,
            updated: NOW - DAY,
            closed: (state != State::Open).then_some(NOW - 2 * DAY),
            ..Default::default()
        }
    }

    #[test]
    fn reads_priority_labels() {
        for (label, p) in [
            ("P1", 1),
            ("priority: p2", 2),
            ("prio/P8", 8),
            ("P9", 9),
            ("priority-9", 9),
            ("p3-high", 3),
        ] {
            assert_eq!(priority_of(label), Some(p), "{label}");
        }
        for label in [
            "P?",
            "P10",
            "mvp1",
            "help",
            "p",
            "phase-2",
            "priority-high",
            "v-1",
        ] {
            assert_eq!(priority_of(label), None, "{label}");
        }
    }

    #[test]
    fn reads_paused_labels() {
        for label in [
            "P?",
            "p?",
            "priority: p?",
            "prio/P?",
            "priority-?",
            "P? paused",
        ] {
            assert!(is_paused(label), "{label}");
        }
        for label in ["P1", "help?", "what?", "?", "status: ?", "P9"] {
            assert!(!is_paused(label), "{label}");
        }
    }

    #[test]
    fn a_paused_item_ranks_after_priorities_and_waits_in_triage() {
        let mut paused = item(1, false, State::Open);
        paused.labels = vec!["P?".into()];
        let mut someday = item(2, false, State::Open);
        someday.labels = vec!["P9".into()];
        let both = Item {
            labels: vec!["P?".into(), "P3".into()],
            ..item(3, false, State::Open)
        };
        let none = item(4, false, State::Open);
        assert_eq!(
            (
                paused.priority(),
                paused.rank(),
                someday.rank(),
                both.rank()
            ),
            (None, Some(PAUSED), Some(9), Some(3))
        );
        let snapshot = Snapshot {
            items: vec![none, paused, someday, both],
            ..Default::default()
        };
        let view = View::new(&snapshot, &Filter::default(), NOW);
        let column = |n: u64| view.column(view.items.iter().find(|i| i.number == n).unwrap());
        assert_eq!(column(1), Some(Column::Triage));
        assert_eq!(column(2), Some(Column::Backlog));
        let mut order = view.items.clone();
        Order::Priority.sort(&mut order);
        let numbers: Vec<u64> = order.iter().map(|i| i.number).collect();
        assert_eq!(numbers, [3, 2, 1, 4]);
    }

    #[test]
    fn places_cards_and_folds_linked_pull_requests() {
        let mut triage = item(1, false, State::Open);
        triage.title = "t".into();
        let mut backlog = item(2, false, State::Open);
        backlog.labels = vec!["P2".into()];
        let reviewed = item(3, false, State::Open);
        let mut pr = item(4, true, State::Open);
        pr.closes = vec![3];
        let done = item(5, false, State::Done);
        let dropped = item(6, false, State::Dropped);
        let mut old = item(7, false, State::Done);
        old.closed = Some(NOW - 60 * DAY);
        let snapshot = Snapshot {
            items: vec![triage, backlog, reviewed, pr, done, dropped, old],
            ..Default::default()
        };
        let view = View::new(&snapshot, &Filter::default(), NOW);
        let numbers: Vec<Vec<u64>> = view
            .board()
            .iter()
            .map(|c| c.iter().map(|i| i.number).collect())
            .collect();
        assert_eq!(
            numbers,
            [vec![1], vec![2], vec![], vec![3], vec![], vec![5]]
        );
        let c = view.counts(view.items.iter().copied());
        assert_eq!(
            (
                c.open_issues,
                c.open_pulls,
                c.closed_issues,
                c.dropped_issues
            ),
            (3, 1, 1, 1)
        );
    }

    #[test]
    fn filters_by_audience_person_and_label() {
        let mut a = item(1, false, State::Open);
        a.association = "MEMBER".into();
        let mut b = item(2, false, State::Done);
        b.closer = Some("bob".into());
        b.labels = vec!["bug".into()];
        let snapshot = Snapshot {
            items: vec![a, b],
            ..Default::default()
        };
        let pick = |f: Filter| {
            View::new(&snapshot, &f, NOW)
                .items
                .iter()
                .map(|i| i.number)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pick(Filter {
                audience: Audience::Team,
                ..Default::default()
            }),
            [1]
        );
        assert_eq!(
            pick(Filter {
                audience: Audience::External,
                ..Default::default()
            }),
            [2]
        );
        assert_eq!(
            pick(Filter {
                person: Some("bob".into()),
                ..Default::default()
            }),
            [2]
        );
        assert_eq!(
            pick(Filter {
                label: Some("bug".into()),
                ..Default::default()
            }),
            [2]
        );
        let view = View::new(&snapshot, &Filter::default(), NOW);
        assert_eq!(view.people()[0].login, "bob");
        assert_eq!(view.time_to_close(false).median, Some(8 * DAY));
    }

    #[test]
    fn points_out_what_needs_attention() {
        let mut urgent = item(1, false, State::Open);
        urgent.labels = vec!["P1".into()];
        let snapshot = Snapshot {
            items: vec![urgent],
            ..Default::default()
        };
        let view = View::new(&snapshot, &Filter::default(), NOW);
        let found = view.insights(0);
        assert_eq!(found[0].severity, Severity::Act);
        assert!(found.iter().any(|i| i.text.starts_with("1 urgent")));
        assert!(found.iter().any(|i| i.text.contains("outside the team")));
        // No comparison without history for the previous period.
        assert_eq!(view.trend(NOW - 40 * DAY), None);
        assert!(view.trend(NOW - 90 * DAY).is_some());
    }

    #[test]
    fn judges_whether_a_pull_request_can_be_merged() {
        let mut p = item(1, true, State::Open);
        p.mergeable = "MERGEABLE".into();
        assert_eq!(p.readiness(), Readiness::NeedsReview);
        p.decision = "APPROVED".into();
        assert_eq!(p.readiness(), Readiness::Ready);
        p.checks = "PENDING".into();
        assert_eq!(p.readiness(), Readiness::Approved);
        p.checks = "FAILURE".into();
        assert_eq!(p.readiness(), Readiness::Failing);
        p.mergeable = "CONFLICTING".into();
        assert_eq!(p.readiness(), Readiness::Conflicts);
        p.draft = true;
        assert_eq!(p.readiness(), Readiness::Draft);
    }

    #[test]
    fn sorts_by_label_with_unlabelled_last() {
        let (mut a, b, mut c) = (
            item(1, false, State::Open),
            item(2, false, State::Open),
            item(3, false, State::Open),
        );
        a.labels = vec!["zeta".into()];
        c.labels = vec!["Alpha".into()];
        let mut list = vec![&a, &b, &c];
        Order::Label.sort(&mut list);
        assert_eq!(list.iter().map(|i| i.number).collect::<Vec<_>>(), [3, 1, 2]);
    }

    #[test]
    fn summarises_durations() {
        assert_eq!(spread([1, 2, 3, 10].into_iter()).median, Some(2));
        assert_eq!(spread(1..=10).p90, Some(9));
        assert_eq!(spread(std::iter::empty()).median, None);
    }

    #[test]
    fn parses_timestamps() {
        assert_eq!(epoch("1970-01-02T00:00:01Z"), Some(86401));
        assert_eq!(epoch("2024-03-01T00:00:00Z"), Some(1_709_251_200));
        assert_eq!(epoch("nonsense"), None);
    }
}
