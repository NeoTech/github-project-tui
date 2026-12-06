//! The reading pane.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};
use unicode_width::UnicodeWidthChar;

use crate::app::{App, Data, Focus, Key, Section};
use crate::gh::{Comment, Issue, Job, Label, PullRequest, Run, User};
use crate::render;

use super::pane_block;
use super::theme::{ago, clean, label_color, outcome_color, outcome_mark, state_mark};

type Lines = Vec<Line<'static>>;

pub(super) fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub(super) fn heading(text: impl Into<String>) -> Line<'static> {
    Line::styled(
        text.into(),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )
}

pub(super) fn title(text: &str) -> Line<'static> {
    Line::styled(clean(text), Style::default().add_modifier(Modifier::BOLD))
}

pub(super) fn field(name: &str, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{name:<10}"), dim()),
        Span::raw(value.into()),
    ])
}

fn login(user: &Option<User>) -> String {
    user.as_ref()
        .map(|u| clean(&u.login))
        .unwrap_or_else(|| "ghost".into())
}

fn people(users: &[User]) -> String {
    if users.is_empty() {
        return "nobody".into();
    }
    users
        .iter()
        .map(|u| clean(&u.login))
        .collect::<Vec<_>>()
        .join(", ")
}

fn labels(list: &[Label]) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("{:<10}", "Labels"), dim())];
    if list.is_empty() {
        spans.push(Span::raw("none"));
    }
    for l in list {
        spans.push(Span::styled(
            format!("[{}] ", clean(&l.name)),
            Style::default().fg(label_color(&l.color)),
        ));
    }
    Line::from(spans)
}

fn body(out: &mut Lines, text: &str) {
    out.push(Line::default());
    if text.trim().is_empty() {
        out.push(Line::styled("No description.", dim()));
    } else {
        out.extend(render::markdown(text));
    }
}

fn comments(out: &mut Lines, list: &[Comment]) {
    for c in list {
        out.push(Line::default());
        let when = c.created_at.as_deref().map(ago).unwrap_or_default();
        out.push(heading(format!("── {} commented {when}", login(&c.author))));
        out.extend(render::markdown(&c.body));
    }
}

fn issue(i: &Issue) -> Lines {
    let mut out = vec![
        title(&i.title),
        Line::from(vec![
            state_mark(&i.state, false),
            Span::raw(format!(
                "{} · #{} by {} ",
                i.state,
                i.number,
                login(&i.author)
            )),
            Span::styled(format!("updated {}", ago(&i.updated_at)), dim()),
        ]),
        labels(&i.labels),
        field("Assigned", people(&i.assignees)),
        field("Link", clean(&i.url)),
    ];
    body(&mut out, &i.body);
    comments(&mut out, &i.comments);
    out
}

fn pull(p: &PullRequest) -> Lines {
    let state = if p.is_draft && p.state == "OPEN" {
        "DRAFT"
    } else {
        &p.state
    };
    let mut out = vec![
        title(&p.title),
        Line::from(vec![
            state_mark(&p.state, p.is_draft),
            Span::raw(format!("{state} · #{} by {} ", p.number, login(&p.author))),
            Span::styled(format!("updated {}", ago(&p.updated_at)), dim()),
        ]),
        field(
            "Branches",
            format!("{} → {}", clean(&p.head_ref_name), clean(&p.base_ref_name)),
        ),
        labels(&p.labels),
        field("Assigned", people(&p.assignees)),
    ];
    if let Some(d) = p.review_decision.as_deref().filter(|d| !d.is_empty()) {
        out.push(Line::from(vec![
            Span::styled(format!("{:<10}", "Review"), dim()),
            Span::styled(d.to_string(), Style::default().fg(outcome_color(d))),
        ]));
    }
    if let Some(m) = &p.mergeable {
        out.push(field("Mergeable", m.clone()));
    }
    out.push(field("Link", clean(&p.url)));
    if let Some(checks) = p.status_check_rollup.as_ref().filter(|c| !c.is_empty()) {
        out.push(Line::default());
        out.push(heading("Checks"));
        for c in checks {
            out.push(Line::from(vec![
                outcome_mark(c.outcome()),
                Span::raw(clean(c.label())),
            ]));
        }
    }
    if !p.files.is_empty() {
        out.push(Line::default());
        out.push(heading(format!(
            "Files changed: {}  +{} -{}  (d shows the diff)",
            p.files.len(),
            p.additions,
            p.deletions
        )));
        for file in &p.files {
            out.push(Line::from(vec![
                Span::styled(
                    format!("+{:<5}", file.additions),
                    Style::default().fg(Color::Green),
                ),
                Span::styled(
                    format!("-{:<5}", file.deletions),
                    Style::default().fg(Color::Red),
                ),
                Span::raw(clean(&file.path)),
            ]));
        }
    }
    body(&mut out, &p.body);
    for r in &p.reviews {
        out.push(Line::default());
        out.push(heading(format!(
            "── {} reviewed: {}",
            login(&r.author),
            r.state
        )));
        if !r.body.is_empty() {
            out.extend(render::markdown(&r.body));
        }
    }
    comments(&mut out, &p.comments);
    out
}

fn run(r: &Run) -> Lines {
    let mut out = vec![
        title(&r.display_title),
        Line::from(vec![
            outcome_mark(r.outcome()),
            Span::styled(
                r.outcome().to_string(),
                Style::default().fg(outcome_color(r.outcome())),
            ),
            Span::raw(format!(" · {} #{}", clean(&r.workflow_name), r.number)),
        ]),
        field("Branch", clean(&r.head_branch)),
        field("Commit", r.head_sha.chars().take(10).collect::<String>()),
        field("Event", clean(&r.event)),
        field("Started", ago(&r.created_at)),
        field("Link", clean(&r.url)),
        Line::default(),
        heading("Jobs  (v shows logs)"),
    ];
    for job in &r.jobs {
        let outcome = job
            .conclusion
            .as_deref()
            .filter(|c| !c.is_empty())
            .unwrap_or(&job.status);
        out.push(Line::from(vec![
            outcome_mark(outcome),
            Span::styled(
                clean(&job.name),
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ]));
        if let Some(line) = job_runner(job) {
            out.push(line);
        }
        for step in &job.steps {
            let outcome = step
                .conclusion
                .as_deref()
                .filter(|c| !c.is_empty())
                .unwrap_or(&step.status);
            out.push(Line::from(vec![
                Span::raw("    "),
                outcome_mark(outcome),
                Span::raw(clean(&step.name)),
            ]));
        }
    }
    out
}

/// The runner of a job, or the labels a runner needs to take it.
fn job_runner(job: &Job) -> Option<Line<'static>> {
    if let Some(name) = &job.runner_name {
        let group = job
            .runner_group
            .as_deref()
            .map(|g| format!(" (group {})", clean(g)))
            .unwrap_or_default();
        return Some(Line::styled(
            format!("    on runner {}{group}", clean(name)),
            dim(),
        ));
    }
    if job.status == "completed" {
        return None;
    }
    let wanted = if job.labels.is_empty() {
        "waiting for a runner".to_string()
    } else {
        let labels: Vec<String> = job.labels.iter().map(|l| clean(l)).collect();
        format!("waiting for a runner with: {}", labels.join(", "))
    };
    Some(Line::styled(
        format!("    {wanted}"),
        Style::default().fg(Color::Yellow),
    ))
}

fn source(path: &str, text: &str) -> Lines {
    let lower = path.to_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        render::markdown(text)
    } else if lower.ends_with(".yml") || lower.ends_with(".yaml") {
        render::yaml(text)
    } else if lower.ends_with(".diff") || lower.ends_with(".patch") {
        render::diff(text)
    } else {
        render::plain(text)
    }
}

/// Content that needs no loading.
fn local(app: &App) -> Lines {
    match app.section {
        Section::Workflows => {
            let Some(w) = app.workflow() else {
                return Vec::new();
            };
            vec![
                title(&w.name),
                field("State", clean(&w.state)),
                Line::styled("This workflow has no file in the repository.", dim()),
            ]
        }
        Section::Labels => {
            let Some(l) = app.label() else {
                return Vec::new();
            };
            let used = |list: Vec<&Vec<Label>>| {
                list.into_iter()
                    .filter(|ls| ls.iter().any(|x| x.name == l.name))
                    .count()
            };
            let mut out = vec![
                Line::styled(
                    format!("■ {}", clean(&l.name)),
                    Style::default()
                        .fg(label_color(&l.color))
                        .add_modifier(Modifier::BOLD),
                ),
                field("Color", format!("#{}", clean(&l.color))),
                field(
                    "About",
                    clean(l.description.as_deref().unwrap_or("no description")),
                ),
            ];
            if app.panes[Section::Issues.index()].loaded {
                let n = used(app.issues.iter().map(|i| &i.labels).collect());
                out.push(field("Issues", format!("{n} in the loaded list")));
            }
            if app.panes[Section::Pulls.index()].loaded {
                let n = used(app.pulls.iter().map(|i| &i.labels).collect());
                out.push(field("PRs", format!("{n} in the loaded list")));
            }
            out
        }
        Section::Files => {
            let Some(row) = app.file_row() else {
                return Vec::new();
            };
            if let Some(change) = app.staged.get(&row.path) {
                let mut out = vec![Line::styled(
                    "Staged, not yet committed (C commits, u unstages)",
                    Style::default().fg(Color::Yellow),
                )];
                match &change.content {
                    Some(text) => out.extend(source(&row.path, text)),
                    None => out.push(Line::styled(
                        "Will be deleted.",
                        Style::default().fg(Color::Red),
                    )),
                }
                return out;
            }
            let mut out = vec![
                title(&row.path),
                Line::styled("Folder. Enter opens or closes it.", dim()),
            ];
            if app.tree.truncated {
                out.push(Line::styled(
                    "GitHub truncated the file list: this repository is very large.",
                    Style::default().fg(Color::Yellow),
                ));
            }
            out
        }
        Section::Runners => super::runners::detail(app, None),
        Section::Roadmap => super::roadmap::detail(app),
        _ => Vec::new(),
    }
}

fn content(app: &App) -> Lines {
    let Some(key) = app.current_key() else {
        return local(app);
    };
    if let Key::RunnerJob(_) = key {
        return super::runners::detail(app, app.details.get(&key));
    }
    let Some(detail) = app.details.get(&key) else {
        return vec![Line::styled("Loading…", dim())];
    };
    let mut out = Vec::new();
    if let Some(e) = &detail.error {
        out.extend(
            render::sanitize(e)
                .lines()
                .map(|l| Line::styled(l.to_string(), Style::default().fg(Color::Red))),
        );
        out.push(Line::styled("Press r to retry.", dim()));
    }
    match &detail.data {
        Some(Data::Issue(i)) => out.extend(issue(i)),
        Some(Data::Pull(p)) => out.extend(pull(p)),
        Some(Data::Run(r)) => out.extend(run(r)),
        // Drawn above, with the runner.
        Some(Data::RunnerJob(_)) => {}
        Some(Data::Text(text)) => match &key {
            _ if text.trim().is_empty() => out.push(Line::styled("Nothing to show.", dim())),
            Key::Diff(_) => out.extend(render::diff(text)),
            Key::Log(..) => out.extend(render::log(text)),
            Key::Workflow(path) | Key::Blob { path, .. } => {
                out.push(Line::styled(format!("{}  (e edits)", clean(path)), dim()));
                out.extend(source(path, text));
            }
            _ => out.extend(render::plain(text)),
        },
        None if detail.error.is_none() => out.push(Line::styled("Loading…", dim())),
        None => {}
    }
    out
}

/// Wraps styled lines to `width` columns, breaking at spaces where possible.
/// Doing this here, not in the widget, makes the scroll range exact.
pub fn wrap(lines: Lines, width: usize) -> Lines {
    let width = width.max(2);
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if line.width() <= width {
            out.push(line);
            continue;
        }
        let chars: Vec<(char, Style)> = line
            .spans
            .iter()
            .flat_map(|s| {
                let style = line.style.patch(s.style);
                s.content.chars().map(move |c| (c, style))
            })
            .collect();
        let mut start = 0;
        while start < chars.len() {
            let (mut end, mut used, mut space) = (start, 0, None);
            while end < chars.len() {
                let w = chars[end].0.width().unwrap_or(0);
                if used + w > width {
                    break;
                }
                used += w;
                if chars[end].0 == ' ' {
                    space = Some(end);
                }
                end += 1;
            }
            let mut next = end;
            if end < chars.len() {
                // Prefer a space, unless that would leave the line mostly empty.
                if chars[end].0 == ' ' {
                    next = end + 1;
                } else if let Some(s) = space.filter(|&s| s > start + width / 3) {
                    end = s;
                    next = s + 1;
                }
            }
            let mut spans: Vec<Span<'static>> = Vec::new();
            for &(c, style) in &chars[start..end] {
                match spans.last_mut() {
                    Some(last) if last.style == style => last.content.to_mut().push(c),
                    _ => spans.push(Span::styled(c.to_string(), style)),
                }
            }
            out.push(Line::from(spans));
            start = next.max(start + 1);
        }
    }
    out
}

pub fn draw(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Detail;
    let name = match app.current_key() {
        Some(Key::Diff(n)) => format!(" Diff of #{n} "),
        Some(Key::Log(_, true)) => " Failed steps log ".into(),
        Some(Key::Log(_, false)) => " Full log ".into(),
        _ if app.section == Section::Runners => " Runner ".into(),
        None if app.section == Section::Roadmap => " Area ".into(),
        _ => " Read ".into(),
    };
    let loading = app
        .current_key()
        .and_then(|k| app.details.get(&k))
        .is_some_and(|d| d.loading);
    let mut block = pane_block(name, focused);
    if loading {
        block = block.title(Line::styled(" loading… ", dim()).right_aligned());
    }
    let inner = block.inner(area).inner(ratatui::layout::Margin::new(1, 0));
    f.render_widget(block, area);
    if app.rendered.as_ref().is_none_or(|r| r.0 != inner.width) {
        app.rendered = Some((inner.width, wrap(content(app), inner.width as usize)));
    }
    let Some((_, lines)) = &app.rendered else {
        return;
    };
    let height = inner.height as usize;
    let max = lines.len().saturating_sub(height);
    app.detail_scroll = app.detail_scroll.min(max);
    let shown: Lines = lines
        .iter()
        .skip(app.detail_scroll)
        .take(height)
        .cloned()
        .collect();
    f.render_widget(Paragraph::new(shown), inner);
    if max > 0 {
        let mut state = ScrollbarState::new(max).position(app.detail_scroll);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None),
            area.inner(ratatui::layout::Margin::new(0, 1)),
            &mut state,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_at_spaces_and_splits_long_words() {
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        };
        let out = wrap(
            vec![Line::raw("alpha beta gamma"), Line::raw("abcdefghijkl")],
            10,
        );
        let got: Vec<String> = out.iter().map(text).collect();
        assert_eq!(got, ["alpha beta", "gamma", "abcdefghij", "kl"]);
    }

    #[test]
    fn a_job_shows_its_runner_or_the_labels_it_waits_for() {
        let text = |l: Option<Line>| {
            l.map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.to_string())
                    .collect::<String>()
            })
        };
        let taken = Job {
            status: "in_progress".into(),
            runner_name: Some("builder".into()),
            runner_group: Some("Default".into()),
            ..Default::default()
        };
        assert_eq!(
            text(job_runner(&taken)).as_deref(),
            Some("    on runner builder (group Default)")
        );
        let waiting = Job {
            status: "queued".into(),
            labels: vec!["self-hosted".into(), "gpu".into()],
            ..Default::default()
        };
        assert_eq!(
            text(job_runner(&waiting)).as_deref(),
            Some("    waiting for a runner with: self-hosted, gpu")
        );
        // A job that ended before any runner took it says nothing.
        let skipped = Job {
            status: "completed".into(),
            ..waiting
        };
        assert_eq!(text(job_runner(&skipped)), None);
    }
}
