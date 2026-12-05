//! The full-screen statistics window.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use unicode_width::UnicodeWidthChar;

use crate::app::{App, StatsPage, StatsState, Target};
use crate::gh::Run;
use crate::stats::{
    Audience, Column, DAY, Item, Live, Order, PAUSED, Readiness, STALE_DAYS, Severity, Spread,
    State, View, epoch, now, rank_name,
};

use super::detail::wrap;
use super::theme::{clean, outcome_mark};
use super::{hint_bar, selection_style};

type Lines = Vec<Line<'static>>;

const MIN_COLUMN: usize = 18;

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn heading(text: impl Into<String>) -> Line<'static> {
    Line::styled(
        text.into(),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )
}

fn note(text: impl Into<String>) -> Line<'static> {
    Line::styled(text.into(), dim())
}

/// Truncates or pads to exactly `width` columns.
pub fn fit(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let total: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
    let limit = if total > width {
        width.saturating_sub(1)
    } else {
        width
    };
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > limit {
            break;
        }
        used += w;
        out.push(c);
    }
    if total > width && width > 0 {
        out.push('…');
        used += 1;
    }
    out.extend(std::iter::repeat_n(' ', width - used));
    out
}

pub fn duration(seconds: Option<i64>) -> String {
    match seconds {
        None => "-".into(),
        Some(s) if s < 3600 => format!("{}m", s / 60),
        Some(s) if s < 2 * DAY => format!("{}h", s / 3600),
        Some(s) => format!("{:.1}d", s as f64 / DAY as f64),
    }
}

fn bar(value: usize, max: usize, width: usize) -> String {
    let filled = if value == 0 {
        0
    } else {
        (value * width).div_ceil(max.max(1)).min(width)
    };
    format!("{}{}", "█".repeat(filled), " ".repeat(width - filled))
}

/// Colour of a rank, as given by [`Item::rank`].
fn priority_color(p: Option<u8>) -> Color {
    match p {
        Some(0 | 1) => Color::Red,
        Some(2) => Color::LightRed,
        Some(3 | 4) => Color::Yellow,
        Some(PAUSED) => Color::Magenta,
        Some(_) => Color::Blue,
        None => Color::DarkGray,
    }
}

/// Every rank, most urgent first, then none.
fn ranks() -> impl Iterator<Item = Option<u8>> {
    (0..=9).chain([PAUSED]).map(Some).chain([None])
}

fn rank_label(p: Option<u8>, paused: &str) -> String {
    match p {
        Some(PAUSED) => format!("P? {paused}"),
        Some(p) => rank_name(p),
        None => "none".into(),
    }
}

fn spread_line(name: &str, s: Spread) -> Line<'static> {
    Line::from(vec![
        Span::raw(fit(name, 26)),
        Span::styled(
            format!("{:>8}", duration(s.median)),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("{:>10}", duration(s.p90))),
        Span::styled(format!("{:>8}", s.count), dim()),
    ])
}

/// One line naming an item.
fn entry(i: &Item, view: &View, width: usize) -> Line<'static> {
    let p = i.rank();
    let head = format!(
        "{} {:<3}#{:<6}",
        if i.pull { "PR " } else { "Iss" },
        p.map(rank_name).unwrap_or_default(),
        i.number
    );
    let tail = format!(
        "  {} · {} old",
        clean(&i.author),
        duration(Some(view.now - i.created))
    );
    let room = width
        .saturating_sub(head.len() + tail.chars().count())
        .max(10);
    Line::from(vec![
        Span::styled(head, Style::default().fg(priority_color(p))),
        Span::raw(fit(&clean(&i.title), room)),
        Span::styled(tail, dim()),
    ])
}

fn listing(out: &mut Lines, title: &str, mut items: Vec<&Item>, view: &View, width: usize) {
    out.push(Line::default());
    out.push(heading(format!("{title} ({})", items.len())));
    items.sort_by_key(|i| (i.rank().unwrap_or(u8::MAX), i.created));
    for i in items.iter().take(15) {
        out.push(entry(i, view, width));
    }
    if items.len() > 15 {
        out.push(note(format!("… and {} more", items.len() - 15)));
    }
}

/// Places two blocks of lines next to each other, the left one `width` columns wide.
fn beside(left: Lines, right: Lines, width: usize) -> Lines {
    let rows = left.len().max(right.len());
    let (mut left, mut right) = (left.into_iter(), right.into_iter());
    (0..rows)
        .map(|_| {
            let l = left.next().unwrap_or_default();
            let pad = width.saturating_sub(l.width());
            let style = l.style;
            let mut spans: Vec<Span> = l
                .spans
                .into_iter()
                .map(|s| Span::styled(s.content, style.patch(s.style)))
                .collect();
            spans.push(Span::raw(" ".repeat(pad + 3)));
            if let Some(r) = right.next() {
                spans.extend(
                    r.spans
                        .into_iter()
                        .map(|s| Span::styled(s.content, r.style.patch(s.style))),
                );
            }
            Line::from(spans)
        })
        .collect()
}

/// Large headline figures, as many per row as fit.
fn tiles(figures: &[(&str, String, String, Color)], width: usize) -> Lines {
    const TILE: usize = 24;
    let per_row = (width / TILE).clamp(1, figures.len().max(1));
    let each = width / per_row;
    let inner = each.saturating_sub(4).max(8);
    let mut out = Vec::new();
    for row in figures.chunks(per_row) {
        let mut lines: [Vec<Span<'static>>; 5] = Default::default();
        for (name, value, detail, color) in row {
            let edge = Style::default().fg(*color);
            lines[0].push(Span::styled(format!("╭{}╮ ", "─".repeat(inner)), edge));
            let cells = [
                (name.to_string(), dim()),
                (value.clone(), edge.add_modifier(Modifier::BOLD)),
                (detail.clone(), dim()),
            ];
            for (line, (text, style)) in lines[1..4].iter_mut().zip(cells) {
                line.push(Span::styled("│", edge));
                line.push(Span::styled(fit(&format!(" {text}"), inner), style));
                line.push(Span::styled("│ ", edge));
            }
            lines[4].push(Span::styled(format!("╰{}╯ ", "─".repeat(inner)), edge));
        }
        out.extend(lines.map(Line::from));
    }
    out
}

fn headline(view: &View, history: i64, width: usize) -> Lines {
    let c = view.counts(view.items.iter().copied());
    let delivered = c.closed_issues + c.merged_pulls;
    let trend = match view.trend(history) {
        Some((now, before)) => format!("{:+} vs previous period", now as i64 - before as i64),
        None => format!("{} issues, {} PRs", c.closed_issues, c.merged_pulls),
    };
    let close = view.time_to_close(false);
    let merge = view.time_to_close(true);
    let reply = view.response_time(view.items.iter().copied());
    tiles(
        &[
            (
                "Open issues",
                c.open_issues.to_string(),
                format!("+{} opened", c.opened_issues),
                Color::Yellow,
            ),
            (
                "Open pull requests",
                c.open_pulls.to_string(),
                format!("+{} opened", c.opened_pulls),
                Color::Magenta,
            ),
            ("Delivered", delivered.to_string(), trend, Color::Green),
            (
                "Issue time to close",
                duration(close.median),
                format!("90% within {}", duration(close.p90)),
                Color::Cyan,
            ),
            (
                "PR time to merge",
                duration(merge.median),
                format!("90% within {}", duration(merge.p90)),
                Color::Cyan,
            ),
            (
                "First reply",
                duration(reply.median),
                format!("{} still waiting", c.unanswered),
                Color::Blue,
            ),
        ],
        width,
    )
}

fn insights(view: &View, history: i64, width: usize) -> Lines {
    let mut out = vec![heading("Insights")];
    let found = view.insights(history);
    if found.is_empty() {
        out.push(note("Nothing stands out for these filters."));
    }
    for i in found {
        let (mark, color) = match i.severity {
            Severity::Act => ("▲ act    ", Color::Red),
            Severity::Watch => ("● watch  ", Color::Yellow),
            Severity::Good => ("✓ good   ", Color::Green),
        };
        let body = wrap(
            vec![Line::raw(clean(&i.text))],
            width.saturating_sub(9).max(10),
        );
        for (n, line) in body.into_iter().enumerate() {
            let lead = if n == 0 { mark } else { "         " };
            let mut spans = vec![Span::styled(lead, Style::default().fg(color))];
            spans.extend(line.spans);
            out.push(Line::from(spans));
        }
    }
    out
}

fn distribution(view: &View, width: usize) -> Lines {
    let room = width.saturating_sub(21).clamp(5, 40);
    let mut out = vec![heading("Board right now")];
    let board = view.board();
    let max = board.iter().map(Vec::len).max().unwrap_or(0);
    for column in Column::ALL {
        let n = board[column as usize].len();
        out.push(Line::from(vec![
            Span::raw(fit(column.name(), 13)),
            Span::raw(format!("{n:>5}  ")),
            Span::styled(bar(n, max, room), Style::default().fg(Color::Cyan)),
        ]));
    }
    out.push(Line::default());
    out.push(heading("Open by priority"));
    let open = |p: Option<u8>| {
        view.items
            .iter()
            .filter(|i| i.state == State::Open && i.rank() == p)
            .count()
    };
    let counts: Vec<(Option<u8>, usize)> = ranks().map(|p| (p, open(p))).collect();
    let max = counts.iter().map(|c| c.1).max().unwrap_or(0);
    for (p, n) in counts {
        if matches!(p, Some(0 | 9 | PAUSED)) && n == 0 {
            continue;
        }
        let name = rank_label(p, "paused");
        out.push(Line::from(vec![
            Span::raw(fit(&name, 13)),
            Span::raw(format!("{n:>5}  ")),
            Span::styled(bar(n, max, room), Style::default().fg(priority_color(p))),
        ]));
    }
    out
}

fn activity(view: &View, width: usize) -> Lines {
    let mut out = vec![heading("Who is closing and merging")];
    let people = view.people();
    let active: Vec<_> = people
        .iter()
        .filter(|p| p.issues_closed + p.merges > 0)
        .take(8)
        .collect();
    let max = active
        .iter()
        .map(|p| p.issues_closed + p.merges)
        .max()
        .unwrap_or(0);
    let room = width.saturating_sub(26).clamp(5, 30);
    for p in &active {
        let n = p.issues_closed + p.merges;
        out.push(Line::from(vec![
            Span::raw(fit(&clean(&p.login), 18)),
            Span::raw(format!("{n:>5}  ")),
            Span::styled(bar(n, max, room), Style::default().fg(Color::Green)),
        ]));
    }
    if active.is_empty() {
        out.push(note("Nothing closed or merged in this period."));
    }
    out.push(Line::default());
    out.push(heading("Top labels on open items"));
    let tags = view.tags();
    let max = tags
        .iter()
        .map(|t| t.open_issues + t.open_pulls)
        .max()
        .unwrap_or(0);
    for t in tags
        .iter()
        .take(8)
        .filter(|t| t.open_issues + t.open_pulls > 0)
    {
        let n = t.open_issues + t.open_pulls;
        out.push(Line::from(vec![
            Span::raw(fit(&clean(&t.name), 18)),
            Span::raw(format!("{n:>5}  ")),
            Span::styled(bar(n, max, room), Style::default().fg(Color::Magenta)),
        ]));
    }
    out
}

fn overview(view: &View, history: i64, width: usize) -> Lines {
    let mut out = headline(view, history, width);
    out.push(Line::default());
    out.extend(insights(view, history, width));
    out.push(Line::default());
    if width >= 100 {
        let half = (width - 3) / 2;
        out.extend(beside(distribution(view, half), activity(view, half), half));
    } else {
        out.extend(distribution(view, width));
        out.push(Line::default());
        out.extend(activity(view, width));
    }
    let c = view.counts(view.items.iter().copied());
    out.push(Line::default());
    out.push(note(format!(
        "Closed without completing: {} issues, {} PRs · stale (untouched {STALE_DAYS} days): {}",
        c.dropped_issues, c.dropped_pulls, c.stale
    )));
    out
}

/// The board and, if a card is selected, the line it starts on.
fn board(state: &StatsState, view: &View, width: usize) -> (Lines, Option<usize>) {
    let columns = view.board();
    let (column, card) = state.board_cursor(&columns);
    // Show as many columns as fit, scrolled so that the selected one is visible.
    let shown = (width / MIN_COLUMN).clamp(1, columns.len());
    let first = column.saturating_sub(shown - 1).min(columns.len() - shown);
    let each = width / shown;
    let text = each.saturating_sub(2).max(4);

    let mut header = Vec::new();
    for c in first..first + shown {
        let mut name = format!("{} ({})", Column::ALL[c].name(), columns[c].len());
        if c == first && first > 0 {
            name.insert_str(0, "‹ ");
        }
        if c == first + shown - 1 && c + 1 < columns.len() {
            name = format!("{} ›", fit(&name, text.saturating_sub(2)));
        }
        let style = if c == column {
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        };
        header.push(Span::styled(fit(&name, text), style));
        header.push(Span::raw("  "));
    }
    let mut out = vec![Line::from(header), note("─".repeat(width))];

    const HEIGHT: usize = 4;
    let rows = columns[first..first + shown]
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(0);
    let mut at = None;
    for row in 0..rows {
        let mut lines: [Vec<Span<'static>>; 3] = Default::default();
        for (c, column_cards) in columns.iter().enumerate().skip(first).take(shown) {
            let selected = c == column && row == card;
            if selected {
                at = Some(2 + row * HEIGHT);
            }
            let cells = match column_cards.get(row) {
                None => [
                    (String::new(), dim()),
                    (String::new(), dim()),
                    (String::new(), dim()),
                ],
                Some(i) => {
                    let p = i.rank();
                    let tag = p.map(|p| format!("{} ", rank_name(p))).unwrap_or_default();
                    let kind = if i.pull { "PR" } else { "#" };
                    let who = i.assignees.first().unwrap_or(&i.author);
                    let age = duration(Some(view.now - i.closed.unwrap_or(i.created)));
                    [
                        (
                            format!("{tag}{kind}{}", i.number),
                            Style::default().fg(priority_color(p)),
                        ),
                        (clean(&i.title), Style::default()),
                        (format!("{} · {age}", clean(who)), dim()),
                    ]
                }
            };
            for (line, (content, style)) in lines.iter_mut().zip(cells) {
                let style = if selected {
                    selection_style(true)
                } else {
                    style
                };
                line.push(Span::styled(fit(&content, text), style));
                line.push(Span::raw("  "));
            }
        }
        out.extend(lines.map(Line::from));
        out.push(Line::default());
    }
    if rows == 0 {
        out.push(note("No cards match these filters."));
    }
    (out, at)
}

fn priorities(view: &View, width: usize) -> Lines {
    let short = ["Triage", "Backlog", "Progr.", "Review", "Blocked", "Done"];
    let mut header = fit("Priority", 9);
    for s in short {
        header.push_str(&format!("{s:>8}"));
    }
    header.push_str(&format!("{:>10}", "Age(med)"));
    let mut out = vec![heading(header)];
    for p in ranks() {
        let of: Vec<&Item> = view
            .items
            .iter()
            .copied()
            .filter(|i| i.rank() == p)
            .collect();
        let cells = Column::ALL.map(|c| of.iter().filter(|i| view.column(i) == Some(c)).count());
        if matches!(p, Some(0 | 9 | PAUSED)) && cells.iter().all(|&n| n == 0) {
            continue;
        }
        let age = crate::stats::spread(
            of.iter()
                .filter(|i| i.state == State::Open)
                .map(|i| view.now - i.created),
        );
        let name = rank_label(p, "");
        let mut spans = vec![Span::styled(
            fit(&name, 9),
            Style::default().fg(priority_color(p)),
        )];
        for n in cells {
            let style = if n == 0 { dim() } else { Style::default() };
            spans.push(Span::styled(format!("{n:>8}"), style));
        }
        spans.push(Span::raw(format!("{:>10}", duration(age.median))));
        out.push(Line::from(spans));
    }
    out.push(note(
        "Counts include issues and pull requests; Done covers the period.",
    ));
    if view.items.iter().all(|i| i.rank().is_none()) {
        out.push(note(
            "No priority labels found. Labels such as P1, priority: p2 or P? (paused) are recognised.",
        ));
    }
    let urgent = view
        .items
        .iter()
        .copied()
        .filter(|i| i.state == State::Open && i.priority().is_some_and(|p| p <= 2))
        .collect();
    listing(&mut out, "Open P1 and P2 (and P0)", urgent, view, width);
    out
}

fn velocity(view: &View, width: usize) -> Lines {
    let mut out = vec![
        heading(format!(
            "{}{:>8}{:>10}{:>8}",
            fit("How long it takes", 26),
            "median",
            "90th pct",
            "items"
        )),
        spread_line("Issue opened → completed", view.time_to_close(false)),
        spread_line("PR opened → merged", view.time_to_close(true)),
        spread_line(
            "First reply",
            view.response_time(view.items.iter().copied()),
        ),
        spread_line("First PR review", view.review_time()),
        Line::default(),
    ];
    let weeks = view.weeks();
    let n = weeks.len() as f64;
    let done: usize = weeks.iter().map(|w| w.closed).sum();
    let merged: usize = weeks.iter().map(|w| w.merged).sum();
    out.push(Line::from(format!(
        "Per week: {:.1} issues completed, {:.1} PRs merged",
        done as f64 / n,
        merged as f64 / n
    )));
    let max = weeks
        .iter()
        .map(|w| w.opened.max(w.closed).max(w.merged))
        .max()
        .unwrap_or(0);
    let room = width.saturating_sub(18).clamp(5, 50);
    out.push(Line::default());
    out.push(heading("Week by week, oldest first"));
    for w in weeks {
        let label = if w.ends_ago == 0 {
            "last 7 days".into()
        } else {
            format!("-{}d", w.ends_ago)
        };
        let series = [
            ("opened", w.opened, Color::Yellow),
            ("closed", w.closed, Color::Green),
            ("merged", w.merged, Color::Magenta),
        ];
        for (index, (name, value, color)) in series.into_iter().enumerate() {
            out.push(Line::from(vec![
                Span::raw(fit(if index == 0 { &label } else { "" }, 12)),
                Span::styled(format!("{name} {value:>4} "), dim()),
                Span::styled(
                    bar(value, max, room.saturating_sub(6)),
                    Style::default().fg(color),
                ),
            ]));
        }
    }
    out.push(note(
        "opened = issues and PRs · closed = issues completed · merged = PRs",
    ));
    out
}

fn people(view: &View, width: usize) -> Lines {
    let name = width.saturating_sub(54).clamp(12, 28);
    let mut out = vec![heading(format!(
        "{}{:>9}{:>9}{:>9}{:>8}{:>9}{:>9}",
        fit("Who", name),
        "Closed",
        "Merged",
        "Landed",
        "Opened",
        "Reviewed",
        "Assigned"
    ))];
    let list = view.people();
    for p in list.iter().take(60) {
        let mut spans = vec![Span::raw(fit(&clean(&p.login), name))];
        for (n, w) in [
            (p.issues_closed, 9),
            (p.merges, 9),
            (p.authored_merged, 9),
            (p.opened, 8),
            (p.reviewed, 9),
            (p.assigned_open, 9),
        ] {
            let style = if n == 0 { dim() } else { Style::default() };
            spans.push(Span::styled(format!("{n:>w$}"), style));
        }
        out.push(Line::from(spans));
    }
    if list.len() > 60 {
        out.push(note(format!(
            "… and {} more (p picks one person)",
            list.len() - 60
        )));
    }
    out.push(Line::default());
    out.push(note(
        "Closed: issues they completed · Merged: PRs they merged",
    ));
    out.push(note(
        "Landed: their own PRs that merged · Reviewed: PRs active in the period",
    ));
    out.push(note("Assigned: open items assigned to them now"));
    out
}

fn tags(view: &View, width: usize) -> Lines {
    let name = width.saturating_sub(40).clamp(14, 40);
    let mut out = vec![heading(format!(
        "{}{:>9}{:>8}{:>9}{:>13}",
        fit("Label", name),
        "Issues",
        "PRs",
        "Finished",
        "Time to close"
    ))];
    let list = view.tags();
    for t in &list {
        out.push(Line::from(format!(
            "{}{:>9}{:>8}{:>9}{:>13}",
            fit(&clean(&t.name), name),
            t.open_issues,
            t.open_pulls,
            t.finished,
            duration(t.time_to_close.median)
        )));
    }
    if list.is_empty() {
        out.push(note("No labelled items match."));
    }
    out.push(note(
        "Issues and PRs are open now; Finished and Time to close cover the period.",
    ));
    out
}

fn community(view: &View, width: usize) -> Lines {
    let mut out = vec![heading(format!(
        "{}{:>7}{:>8}{:>8}{:>8}{:>9}{:>9}",
        fit("Authors", 13),
        "Open",
        "Opened",
        "Merged",
        "Reply",
        "To merge",
        "No reply"
    ))];
    for audience in &Audience::ALL[1..] {
        let of: Vec<&Item> = view
            .items
            .iter()
            .copied()
            .filter(|i| i.audience() == *audience)
            .collect();
        let c = view.counts(of.iter().copied());
        let merge = crate::stats::spread(
            of.iter()
                .filter(|i| i.pull && view.finished(i))
                .filter_map(|i| Some(i.closed? - i.created)),
        );
        out.push(Line::from(format!(
            "{}{:>7}{:>8}{:>8}{:>8}{:>9}{:>9}",
            fit(audience.name(), 13),
            c.open_issues + c.open_pulls,
            c.opened_issues + c.opened_pulls,
            c.merged_pulls,
            duration(view.response_time(of.iter().copied()).median),
            duration(merge.median),
            c.unanswered
        )));
    }
    out.push(note(
        "team: owners, members, collaborators · contributors: have landed commits",
    ));
    out.push(note(
        "external: everyone else. GitHub may report private members as contributors.",
    ));
    let waiting = view
        .items
        .iter()
        .copied()
        .filter(|i| view.unanswered(i) && i.audience() != Audience::Team)
        .collect();
    listing(
        &mut out,
        "Outside the team and still waiting for a reply",
        waiting,
        view,
        width,
    );
    out
}

/// Builds the Now page: lines plus the entries that can be selected.
struct Page {
    lines: Lines,
    targets: Vec<Target>,
    at: usize,
    /// Line holding the selected entry.
    selected: Option<usize>,
}

impl Page {
    fn entry(&mut self, target: Target, mut spans: Vec<Span<'static>>) {
        let chosen = self.targets.len() == self.at;
        if chosen {
            self.selected = Some(self.lines.len());
            for s in &mut spans {
                s.style = selection_style(true);
            }
        }
        spans.insert(0, Span::raw(if chosen { "› " } else { "  " }));
        self.targets.push(target);
        self.lines.push(Line::from(spans));
    }

    fn title(&mut self, text: String) {
        self.lines.push(Line::default());
        self.lines.push(heading(text));
    }

    fn pull(&mut self, i: &Item, detail: String, width: usize, order: Order) {
        let p = i.rank();
        let head = format!(
            "{:<3}#{:<6}",
            p.map(rank_name).unwrap_or_default(),
            i.number
        );
        let mut tail = format!("  {} · {detail}", clean(&i.author));
        if !i.labels.is_empty() {
            let mut labels: Vec<&String> = i.labels.iter().collect();
            if order == Order::Label {
                labels.sort_by_key(|l| l.to_lowercase());
            }
            let names: Vec<String> = labels.iter().take(3).map(|l| clean(l)).collect();
            tail.push_str(&format!(" [{}]", names.join(", ")));
        }
        // The title keeps at least a third of the line.
        let room = width
            .saturating_sub(head.len() + tail.chars().count() + 2)
            .max(width / 3);
        let spans = vec![
            Span::styled(head, Style::default().fg(priority_color(p))),
            Span::raw(fit(&clean(&i.title), room)),
            Span::styled(tail, dim()),
        ];
        self.entry(Target::Pull(i.clone()), spans);
    }

    fn run(&mut self, r: &Run, width: usize) {
        let since = epoch(&r.created_at).map(|t| now() - t);
        let tail = format!(
            "  {} · {} · {} ago",
            clean(&r.workflow_name),
            clean(&r.head_branch),
            duration(since)
        );
        let room = width
            .saturating_sub(tail.chars().count() + 18)
            .max(width / 3);
        let spans = vec![
            outcome_mark(r.outcome()),
            Span::raw(fit(r.outcome(), 16)),
            Span::raw(fit(&clean(&r.display_title), room)),
            Span::styled(tail, dim()),
        ];
        self.entry(Target::Run(r.clone()), spans);
    }
}

/// The open pull requests that pass the filters.
fn live_pulls<'a>(state: &StatsState, live: &'a Live) -> Vec<&'a Item> {
    let mut pulls: Vec<&Item> = live
        .pulls
        .iter()
        .filter(|i| state.filter.accepts(i))
        .collect();
    state.filter.order.sort(&mut pulls);
    pulls
}

fn wants_review(live: &Live, i: &Item) -> bool {
    !i.draft && i.requested.contains(&live.viewer)
}

/// The "right now" figures shown above the history.
fn right_now(state: &StatsState, width: usize) -> Lines {
    let Some(live) = &state.live else {
        return vec![note("Fetching live data…")];
    };
    let pulls = live_pulls(state, live);
    let of = |r: Readiness| pulls.iter().filter(|i| i.readiness() == r).count();
    let running = live.runs.iter().filter(|r| r.is_active()).count();
    let mine = pulls.iter().filter(|i| wants_review(live, i)).count();
    tiles(
        &[
            (
                "Actions running",
                running.to_string(),
                "queued or in progress".into(),
                Color::Yellow,
            ),
            (
                "Your review wanted",
                mine.to_string(),
                "requested from you".into(),
                Color::Magenta,
            ),
            (
                "Needs review",
                of(Readiness::NeedsReview).to_string(),
                "open, not a draft".into(),
                Color::Blue,
            ),
            (
                "Ready to merge",
                of(Readiness::Ready).to_string(),
                format!("{} approved, waiting", of(Readiness::Approved)),
                Color::Green,
            ),
            (
                "Merge conflicts",
                of(Readiness::Conflicts).to_string(),
                "need a rebase".into(),
                Color::Red,
            ),
            (
                "Checks failing",
                of(Readiness::Failing).to_string(),
                format!("{} changes requested", of(Readiness::ChangesRequested)),
                Color::Red,
            ),
        ],
        width,
    )
}

fn live_page(state: &StatsState, width: usize) -> Page {
    let mut page = Page {
        lines: Vec::new(),
        targets: Vec::new(),
        at: 0,
        selected: None,
    };
    let Some(live) = &state.live else {
        let text = match &state.live_error {
            Some(e) => format!("{}  (r retries)", clean(e)),
            None => "Fetching live data…".into(),
        };
        page.lines.push(note(text));
        return page;
    };
    let order = state.filter.order;
    let pulls = live_pulls(state, live);
    let count = |list: &[&Item]| list.len();

    let running: Vec<&Run> = live.runs.iter().filter(|r| r.is_active()).collect();
    let failed: Vec<&Run> = live
        .runs
        .iter()
        .filter(|r| {
            !r.is_active() && matches!(r.outcome(), "failure" | "timed_out" | "startup_failure")
        })
        .take(5)
        .collect();
    let mine: Vec<&Item> = pulls
        .iter()
        .copied()
        .filter(|i| wants_review(live, i))
        .collect();
    // Reviews that came in on open pull requests, newest first.
    let mut incoming: Vec<(i64, &Item, &str, &str)> = pulls
        .iter()
        .flat_map(|&i| {
            i.verdicts
                .iter()
                .map(move |v| (v.at, i, v.by.as_str(), v.state.as_str()))
        })
        .collect();
    incoming.sort_by_key(|r| std::cmp::Reverse(r.0));
    incoming.truncate(10);

    let total = running.len() + failed.len() + mine.len() + incoming.len() + pulls.len();
    page.at = state.live_at.min(total.saturating_sub(1));
    if live.cut {
        page.lines.push(note(
            "Too many open pull requests: only the most recently updated are shown.",
        ));
    }
    page.title(format!("Running now ({})", running.len()));
    if let Some(e) = &live.runs_error {
        page.lines
            .push(Line::styled(clean(e), Style::default().fg(Color::Red)));
    }
    for r in &running {
        page.run(r, width);
    }
    if !failed.is_empty() {
        page.title("Recently failed".into());
        for r in &failed {
            page.run(r, width);
        }
    }
    page.title(format!("Waiting for your review ({})", count(&mine)));
    for i in &mine {
        page.pull(
            i,
            format!("{} old", duration(Some(now() - i.created))),
            width,
            order,
        );
    }
    page.title("Latest reviews on open pull requests".into());
    for (at, i, by, verdict) in incoming {
        let (word, color) = match verdict {
            "APPROVED" => ("approved", Color::Green),
            "CHANGES_REQUESTED" => ("wants changes", Color::Red),
            "DISMISSED" => ("dismissed", Color::DarkGray),
            _ => ("commented", Color::Yellow),
        };
        let head = format!("{} {word}", clean(by));
        let tail = format!("  {} ago", duration(Some(now() - at)));
        let room = width.saturating_sub(40 + tail.len()).max(width / 4);
        let spans = vec![
            Span::styled(fit(&head, 30), Style::default().fg(color)),
            Span::styled(
                format!("#{:<6}", i.number),
                Style::default().fg(Color::Yellow),
            ),
            Span::raw(fit(&clean(&i.title), room)),
            Span::styled(tail, dim()),
        ];
        page.entry(Target::Pull(i.clone()), spans);
    }
    for group in Readiness::ALL {
        let list: Vec<&Item> = pulls
            .iter()
            .copied()
            .filter(|i| i.readiness() == group)
            .collect();
        if list.is_empty() && group != Readiness::Ready && group != Readiness::Conflicts {
            continue;
        }
        page.title(format!("{} ({})", group.name(), list.len()));
        for i in list {
            let detail = if !i.requested.is_empty() && group == Readiness::NeedsReview {
                let who: Vec<String> = i.requested.iter().take(3).map(|r| clean(r)).collect();
                format!("asked: {}", who.join(", "))
            } else {
                format!("updated {} ago", duration(Some(now() - i.updated)))
            };
            page.pull(i, detail, width, order);
        }
    }
    page.lines.push(Line::default());
    page.lines.push(note(
        "GitHub works out mergeability lazily; a refresh may move a pull request.",
    ));
    page
}

/// The selected page, with the line that should be kept on screen.
fn page(state: &StatsState, width: usize) -> (Lines, Option<usize>) {
    let (Some(snapshot), Some(view)) = (&state.snapshot, state.view()) else {
        let text = match &state.error {
            Some(e) => format!("{}  (r retries)", clean(e)),
            None => format!(
                "Collecting history from GitHub: {} items so far. Large repositories take a minute or two; the Now page is ready sooner.",
                state.progress.load(std::sync::atomic::Ordering::Relaxed)
            ),
        };
        // Live figures do not depend on the history.
        let mut lines = match state.page {
            StatsPage::Overview => right_now(state, width),
            _ => Vec::new(),
        };
        lines.push(note(text));
        return (lines, None);
    };
    let warn = |text: String| Line::styled(text, Style::default().fg(Color::Red));
    let mut out = Vec::new();
    if let Some(e) = &state.error {
        out.push(warn(format!(
            "Refresh failed, showing older figures: {}",
            clean(e)
        )));
    }
    if snapshot.since > view.from {
        out.push(warn(format!(
            "Incomplete: history only reaches back {} days; closed counts are too low.",
            (view.now - snapshot.since) / DAY
        )));
    }
    if snapshot.open_cut {
        out.push(warn(
            "Incomplete: too many open items; only the most recently updated are counted.".into(),
        ));
    }
    let head = out.len();
    let (body, at) = match state.page {
        StatsPage::Overview => {
            let mut lines = right_now(state, width);
            lines.extend(overview(&view, snapshot.since, width));
            (lines, None)
        }
        StatsPage::Now => (Vec::new(), None),
        StatsPage::Board => board(state, &view, width),
        StatsPage::Priorities => (priorities(&view, width), None),
        StatsPage::Velocity => (velocity(&view, width), None),
        StatsPage::People => (people(&view, width), None),
        StatsPage::Labels => (tags(&view, width), None),
        StatsPage::Community => (community(&view, width), None),
    };
    out.extend(body);
    (out, at.map(|a| a + head))
}

/// Draws the window over the whole screen.
pub fn draw(f: &mut Frame, app: &mut App) {
    // The top bar stays visible and shows which screen this is.
    let screen = f.area();
    let area = Rect::new(
        screen.x,
        screen.y + 1,
        screen.width,
        screen.height.saturating_sub(1),
    );
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Magenta))
        .title(Line::styled(
            format!(" Statistics · {} ", clean(&app.gh.repo)),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    let block = if app.stats.loading {
        block.title(Line::styled(" loading… ", dim()).right_aligned())
    } else {
        block
    };
    let inner = block.inner(area).inner(Margin::new(1, 0));
    f.render_widget(block, area);
    let [tabs, filters, body, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    // Shorten the tab names when the terminal is narrow.
    let wide = tabs.width >= 88;
    let mut x = tabs.x;
    app.stats.tabs.clear();
    for (i, p) in StatsPage::ALL.iter().enumerate() {
        let name: String = p.name().chars().take(if wide { 20 } else { 5 }).collect();
        let text = format!(" {} {name} ", i + 1);
        let w = (text.chars().count() as u16).min(tabs.right().saturating_sub(x));
        let rect = Rect::new(x, tabs.y, w, 1);
        let style = if *p == app.stats.page {
            Style::default()
                .bg(Color::Magenta)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        f.render_widget(Paragraph::new(text).style(style), rect);
        app.stats.tabs.push(rect);
        x += w;
    }

    let filter = &app.stats.filter;
    let mut chosen = vec![
        format!("Last {} days", filter.days()),
        format!("authors: {}", filter.audience.name()),
    ];
    if let Some(p) = &filter.person {
        chosen.push(format!("person: {}", clean(p)));
    }
    if let Some(l) = &filter.label {
        chosen.push(format!("label: {}", clean(l)));
    }
    chosen.push(format!("sort: {}", filter.order.name()));
    let every = match app.settings.live_refresh {
        0 => "auto refresh off".to_string(),
        s if s < 120 => format!("auto refresh {s}s"),
        s => format!("auto refresh {}m", s / 60),
    };
    let age = match &app.stats.live {
        _ if app.stats.live_loading => "refreshing…".to_string(),
        Some(l) => format!("live data {}s old", (now() - l.fetched).max(0)),
        None => "no live data yet".into(),
    };
    let mut fresh = vec![Span::styled(format!("{every} · {age}"), dim())];
    if let Some(why) = app.auto_paused().filter(|_| app.settings.live_refresh > 0) {
        fresh.push(Span::styled(
            format!(" · paused: {why}"),
            Style::default().fg(Color::Yellow),
        ));
    }
    if let (Some(e), Some(_)) = (&app.stats.live_error, &app.stats.live) {
        fresh.push(Span::styled(
            format!(" · refresh failed: {}", clean(e)),
            Style::default().fg(Color::Red),
        ));
    }
    f.render_widget(
        Paragraph::new(vec![
            Line::styled(chosen.join(" · "), Style::default().fg(Color::Yellow)),
            Line::from(fresh),
        ]),
        filters,
    );

    // The Now page needs only live data, so it does not wait for the history.
    let (lines, keep, margin) = if app.stats.page == StatsPage::Now {
        let now_page = live_page(&app.stats, body.width as usize);
        app.stats.live_at = now_page.at;
        app.stats.targets = now_page.targets;
        // Entries are fitted to the width, so line numbers survive wrapping.
        (now_page.lines, now_page.selected, 0)
    } else {
        let (lines, keep) = page(&app.stats, body.width as usize);
        // A board card is three lines tall.
        (lines, keep, 2)
    };
    let lines = wrap(lines, body.width as usize);
    let height = body.height as usize;
    if let Some(at) = keep {
        let tall = margin + 1;
        if at < app.stats.scroll + margin {
            app.stats.scroll = at.saturating_sub(5);
        } else if at + tall > app.stats.scroll + height {
            app.stats.scroll = (at + tall).saturating_sub(height);
        }
    }
    app.stats.scroll = app.stats.scroll.min(lines.len().saturating_sub(height));
    let shown: Lines = lines
        .into_iter()
        .skip(app.stats.scroll)
        .take(height)
        .collect();
    f.render_widget(Paragraph::new(shown), body);

    // Most important first: what does not fit is left out.
    let moving: &[(&str, &str)] = match app.stats.page {
        StatsPage::Board => &[("←→↑↓", "cards"), ("Enter", "open"), ("o", "browser")],
        StatsPage::Now => &[("↑↓", "select"), ("Enter", "open"), ("o", "browser")],
        _ => &[("↑↓", "scroll")],
    };
    let first = [
        ("S", "workspace"),
        ("?", "help"),
        (",", "settings"),
        ("Tab", "page"),
    ];
    let rest = [
        ("r", "refresh"),
        ("i", "interval"),
        ("s", "sort"),
        ("f", "authors"),
        ("w", "period"),
        ("p", "person"),
        ("t", "label"),
        ("x", "clear"),
        ("R", "repository"),
    ];
    let hints = first
        .iter()
        .chain(moving)
        .chain(&rest)
        .map(|&(k, l)| (k.to_string(), l));
    f.render_widget(Paragraph::new(hint_bar(hints, keys.width)), keys);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_every_page_at_awkward_sizes() {
        use crate::stats::{Item, Snapshot, now};
        use ratatui::{Terminal, backend::TestBackend};
        let items: Vec<Item> = (1..40)
            .map(|n| Item {
                number: n,
                pull: n % 3 == 0,
                title: "A rather long title 日本語 ".repeat(3),
                author: format!("user{}", n % 4),
                labels: vec![format!("P{}", n % 9)],
                created: now() - DAY * n as i64,
                updated: now(),
                ..Default::default()
            })
            .collect();
        let mut app = crate::tests::app();
        app.stats.live = Some(crate::stats::Live {
            pulls: items.iter().filter(|i: &&Item| i.pull).cloned().collect(),
            runs: vec![Default::default()],
            ..Default::default()
        });
        app.stats.snapshot = Some(Snapshot {
            items,
            ..Default::default()
        });
        app.open_stats();
        for (w, h) in [(160, 45), (80, 24), (20, 6), (1, 1)] {
            for page in StatsPage::ALL {
                app.stats.page = page;
                app.stats.board_at = (0, 100);
                let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                terminal.draw(|f| crate::ui::draw(f, &mut app, 0)).unwrap();
            }
        }
    }

    #[test]
    fn fits_text_to_a_width() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("日本語", 4), "日… ");
        assert_eq!(fit("x", 0), "");
        assert_eq!(duration(Some(3 * DAY)), "3.0d");
        assert_eq!(bar(0, 0, 3), "   ");
    }
}
