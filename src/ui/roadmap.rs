//! Drawing of the Roadmap page: the area tree in the list, the area in the
//! reading pane.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::App;
use crate::app::roadmap::Row;
use crate::roadmap::{Area, IssueInfo, Progress, Roadmap, States};

use super::detail::{dim, field, heading, title};
use super::theme::clean;

type Lines = Vec<Line<'static>>;

const BAR: usize = 10;

fn bar(percent: u32) -> String {
    let full = (percent.min(100) as usize * BAR) / 100;
    format!("[{}{}]", "█".repeat(full), "░".repeat(BAR - full))
}

fn status_mark(area: &Area) -> Span<'static> {
    match area.status.to_ascii_lowercase().as_str() {
        "active" => Span::styled("★ ", Style::default().fg(Color::Green)),
        "next" => Span::styled("→ ", Style::default().fg(Color::Yellow)),
        _ => Span::styled("· ", dim()),
    }
}

/// The state of a listed issue, as a mark.
fn issue_mark(info: Option<&IssueInfo>) -> Span<'static> {
    match info {
        Some(i) if i.open => Span::styled("● ", Style::default().fg(Color::Green)),
        Some(_) => Span::styled("✕ ", Style::default().fg(Color::Red)),
        None => Span::styled("? ", dim()),
    }
}

/// The most telling closing pull request: an open one, else a merged one.
fn pull_text(info: &IssueInfo) -> Option<String> {
    let rank = |s: &str| match s {
        "OPEN" => 0,
        "MERGED" => 1,
        _ => 2,
    };
    let (n, state) = info.pulls.iter().min_by_key(|p| rank(&p.1))?;
    Some(format!("PR #{n} {}", state.to_lowercase()))
}

fn next_of(doc: &Roadmap, area: &Area, states: Option<&States>) -> Option<u64> {
    area.is_active()
        .then(|| doc.next_issue(area, states?))
        .flatten()
}

/// One issue as a line: state, number, title, priority, pull request, marks.
fn issue_line(doc: &Roadmap, area: &Area, n: u64, states: Option<&States>) -> Line<'static> {
    let info = states.and_then(|s| s.get(&n));
    let mut spans = vec![
        issue_mark(info),
        Span::styled(format!("#{n:<5} "), Style::default().fg(Color::Yellow)),
    ];
    match info {
        Some(i) => spans.push(Span::raw(clean(&i.title))),
        None if states.is_some() => spans.push(Span::styled("not found", dim())),
        None => {}
    }
    if let Some(p) = info.and_then(IssueInfo::priority) {
        let color = if p == "P1" {
            Color::Red
        } else {
            Color::Magenta
        };
        spans.push(Span::styled(format!(" [{p}]"), Style::default().fg(color)));
    }
    if info.is_some_and(|i| i.is_pull) {
        spans.push(Span::styled("  pull request", dim()));
    }
    if let Some(text) = info.and_then(pull_text) {
        spans.push(Span::styled(format!("  {text}"), dim()));
    }
    if area.parked.iter().any(|p| p.issues.contains(&n)) {
        spans.push(Span::styled("  parked", dim()));
    }
    if doc.closing(n).is_some() {
        spans.push(Span::styled("  to close", dim()));
    }
    if next_of(doc, area, states) == Some(n) {
        spans.push(Span::styled(
            "  ← next",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    }
    Line::from(spans)
}

fn percent_text(p: Option<&Progress>) -> String {
    match p {
        Some(p) => format!("{:>3}% {}", p.percent, bar(p.percent)),
        None => "  ?% ".to_string() + &bar(0),
    }
}

/// Widest area name, so that the percent column lines up; long names are cut.
const NAME_WIDTH: usize = 36;

fn name_width(doc: &Roadmap) -> usize {
    doc.areas
        .iter()
        .map(|a| clean(&a.name).width())
        .max()
        .unwrap_or(0)
        .min(NAME_WIDTH)
}

/// `text` cut or filled with spaces to `width` columns.
fn pad(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let chars: Vec<char> = text.chars().collect();
    let long = text.width() > width;
    for (i, c) in chars.iter().enumerate() {
        let w = c.width().unwrap_or(0);
        let room = if long && i + 1 < chars.len() {
            width.saturating_sub(1)
        } else {
            width
        };
        if used + w > room {
            out.push('…');
            used += 1;
            break;
        }
        out.push(*c);
        used += w;
    }
    out.push_str(&" ".repeat(width.saturating_sub(used)));
    out
}

/// A row of the list.
pub fn row(app: &App, i: usize) -> Line<'static> {
    let view = &app.roadmap;
    let (Some(doc), Some(&r)) = (view.doc.as_ref(), view.rows.get(i)) else {
        return Line::default();
    };
    let states = view.states.as_ref();
    match r {
        Row::Area(a) => {
            let Some(area) = doc.areas.get(a) else {
                return Line::default();
            };
            let open = if view.expanded.contains(&area.id) {
                "▾ "
            } else {
                "▸ "
            };
            let progress = states.map(|s| doc.progress(area, s));
            let met = progress
                .as_ref()
                .is_some_and(|p| p.target_met(area) && p.no_open_p1());
            let mut spans = vec![
                Span::styled(open, dim()),
                status_mark(area),
                Span::styled(
                    pad(&clean(&area.name), name_width(doc)),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("  {}", percent_text(progress.as_ref()))),
            ];
            if met {
                spans.push(Span::styled(" ✓", Style::default().fg(Color::Green)));
            }
            Line::from(spans)
        }
        Row::Milestone(a, m) => {
            let Some(ms) = doc.areas.get(a).and_then(|x| x.milestones.get(m)) else {
                return Line::default();
            };
            let closed = ms
                .issues
                .iter()
                .filter(|n| states.and_then(|s| s.get(n)).is_some_and(|i| !i.open))
                .count();
            Line::from(vec![
                Span::raw("    "),
                Span::styled(clean(&ms.name), Style::default().fg(Color::Cyan)),
                Span::styled(format!("  {closed}/{} closed", ms.issues.len()), dim()),
            ])
        }
        Row::Issue(a, _, n) => {
            let Some(area) = doc.areas.get(a) else {
                return Line::default();
            };
            let mut line = issue_line(doc, area, n, states);
            line.spans.insert(0, Span::raw("      "));
            line
        }
    }
}

/// What the empty list says.
pub fn empty_text(app: &App) -> String {
    if app.roadmap.unset || app.roadmap_source().is_none() {
        return "No roadmap file is set for this repository.\n\n\
                Press , (settings) and fill in “Roadmap file”: a path in the repository, \
                such as docs/roadmap/roadmap.toml, or a local file (/…, ./…, ~/…). \
                “Roadmap repository” reads the file and its issues from another \
                repository. The board only reads the file."
            .into();
    }
    match &app.roadmap.note {
        Some(note) if app.roadmap.doc.is_none() => note.clone(),
        _ => "The roadmap lists no areas.".into(),
    }
}

fn check(met: Option<bool>, text: String) -> Line<'static> {
    let (mark, color) = match met {
        Some(true) => ("[x] met      ", Color::Green),
        Some(false) => ("[ ] not met  ", Color::Red),
        None => ("[?] unknown  ", Color::DarkGray),
    };
    Line::from(vec![
        Span::styled(mark, Style::default().fg(color)),
        Span::raw(text),
    ])
}

fn text_block(out: &mut Lines, text: &str) {
    out.extend(text.lines().map(|l| Line::raw(clean(l))));
}

/// The reading pane for an area or milestone row: the whole area.
pub fn detail(app: &App) -> Lines {
    let view = &app.roadmap;
    let Some(doc) = view.doc.as_ref() else {
        return Vec::new();
    };
    let a = match app.roadmap_row() {
        Some(Row::Area(a) | Row::Milestone(a, _) | Row::Issue(a, _, _)) => a,
        None => return Vec::new(),
    };
    let Some(area) = doc.areas.get(a) else {
        return Vec::new();
    };
    let states = view.states.as_ref();
    let progress = states.map(|s| doc.progress(area, s));
    let mut out = vec![
        title(&area.name),
        Line::from(vec![
            status_mark(area),
            Span::raw(format!(
                "{} · order {} · {}",
                area.status, area.order, area.id
            )),
        ]),
    ];
    if let Some(note) = &view.note {
        out.push(Line::styled(
            clean(note),
            Style::default().fg(Color::Yellow),
        ));
    }
    out.push(field("Labels", clean(&area.labels.join(", "))));
    out.push(field("Target", format!("{} %", area.target_percent)));
    let core = match &progress {
        Some(p) => {
            let which = if p.every_listed {
                "every listed issue (fewer than 10 carry P1-P4)"
            } else {
                "listed issues with P1-P4"
            };
            let mut s = format!(
                "{} · {} of {} core issues closed · core: {which}",
                percent_text(Some(p)),
                p.done,
                p.core
            );
            if p.unknown > 0 {
                s.push_str(&format!(" · {} not found", p.unknown));
            }
            s
        }
        None => "not known: issue states were not read".into(),
    };
    out.push(field("Percent", core));
    out.push(field("Source", clean(&view.origin)));
    out.push(field("Updated", clean(&doc.updated())));

    out.push(Line::default());
    out.push(heading("80 percent rule"));
    let target = format!("percent ≥ target ({} %)", area.target_percent);
    out.push(check(progress.as_ref().map(|p| p.target_met(area)), target));
    let p1 = match &progress {
        Some(p) if !p.no_open_p1() => {
            let list: Vec<String> = p.open_p1.iter().map(|n| format!("#{n}")).collect();
            format!("no open P1 in the milestones (open: {})", list.join(" "))
        }
        _ => "no open P1 in the milestones".into(),
    };
    out.push(check(progress.as_ref().map(Progress::no_open_p1), p1));
    out.push(Line::from(vec![
        Span::styled("[ ] by hand  ", Style::default().fg(Color::Yellow)),
        Span::raw("exit criteria: to be checked by a person (list below)"),
    ]));

    if !area.summary.is_empty() {
        out.push(Line::default());
        out.push(heading("Summary"));
        text_block(&mut out, &area.summary);
    }
    if !area.why_here.is_empty() {
        out.push(Line::default());
        out.push(heading("Why here"));
        text_block(&mut out, &area.why_here);
    }
    out.push(Line::default());
    out.push(heading("Exit criteria (checked by a person)"));
    if area.exit_criteria.is_empty() {
        out.push(Line::styled("none written", dim()));
    }
    for c in &area.exit_criteria {
        out.push(Line::raw(format!("[ ] {}", clean(c))));
    }
    for m in &area.milestones {
        out.push(Line::default());
        out.push(heading(format!("Milestone: {}", clean(&m.name))));
        if !m.goal.is_empty() {
            out.push(Line::styled(clean(&m.goal), dim()));
        }
        for &n in &m.issues {
            out.push(issue_line(doc, area, n, states));
        }
    }
    for p in &area.parked {
        out.push(Line::default());
        out.push(heading(format!("Parked: {}", clean(&p.reason))));
        let list: Vec<String> = p.issues.iter().map(|n| format!("#{n}")).collect();
        out.push(Line::raw(list.join(" ")));
    }
    let closing: Vec<_> = doc
        .close
        .iter()
        .filter(|c| area.milestones.iter().any(|m| m.issues.contains(&c.issue)))
        .collect();
    if !closing.is_empty() {
        out.push(Line::default());
        out.push(heading("To close"));
        for c in closing {
            let dup = match c.duplicate_of {
                0 => String::new(),
                d => format!(" (duplicate of #{d})"),
            };
            out.push(Line::raw(format!(
                "#{}{dup}: {}",
                c.issue,
                clean(&c.reason)
            )));
        }
    }
    if !doc.roadmap.rule.is_empty() {
        out.push(Line::default());
        out.push(heading("Rule"));
        text_block(&mut out, &doc.roadmap.rule);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_fill_by_tenths() {
        assert_eq!(bar(0), "[░░░░░░░░░░]");
        assert_eq!(bar(42), "[████░░░░░░]");
        assert_eq!(bar(250), "[██████████]");
    }

    #[test]
    fn names_are_padded_or_cut_to_one_width() {
        assert_eq!(pad("abc", 5), "abc  ");
        assert_eq!(pad("abcdefg", 5), "abcd…");
        assert_eq!(pad("abcde", 5), "abcde");
        assert_eq!(pad("日本語", 4), "日… ");
    }
}
