//! Drawing. Three panes (navigation, list, reading) with dialogs on top.

mod detail;
mod dialogs;
mod roadmap;
mod runners;
mod stats;
mod theme;
mod token;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Paragraph};
use unicode_width::UnicodeWidthStr;

use crate::app::{
    App, Focus, ISSUE_STATES, LogView, PULL_STATES, RUNNER_STATES, Regions, Section, Tone,
};
use theme::{ago, clean, label_color, outcome_mark, state_mark};

const SPINNER: [&str; 4] = ["|", "/", "-", "\\"];

pub fn draw(f: &mut Frame, app: &mut App, frame: usize) {
    let [header, body, status, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());

    draw_header(f, app, header, frame);

    let width = body.width;
    let nav_width = if width >= 100 { 20 } else { 15 };
    let [nav, rest] =
        Layout::horizontal([Constraint::Length(nav_width), Constraint::Min(1)]).areas(body);
    let [list, detail] = if width >= 84 {
        let share = if app.focus == Focus::Detail { 34 } else { 46 };
        Layout::horizontal([Constraint::Percentage(share), Constraint::Min(1)]).areas(rest)
    } else if app.focus == Focus::Detail {
        // Too narrow for three panes: the reading pane takes over the list.
        [Rect::new(rest.x, rest.y, 0, 0), rest]
    } else {
        [rest, Rect::new(rest.right(), rest.y, 0, 0)]
    };
    app.regions = Regions {
        nav,
        list,
        detail,
        modes: mode_areas(header),
    };

    draw_nav(f, app, nav);
    if list.width > 0 {
        draw_list(f, app, list);
    }
    if detail.width > 0 {
        detail::draw(f, app, detail);
    }
    draw_status(f, app, status);
    draw_hints(f, app, hints);
    dialogs::draw(f, app);
}

pub fn pane_block(title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
    let (border, kind) = if focused {
        (Style::default().fg(Color::Cyan), BorderType::Thick)
    } else {
        (Style::default().fg(Color::DarkGray), BorderType::Rounded)
    };
    let mut title: Line = title.into();
    title.style = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    Block::bordered()
        .border_type(kind)
        .border_style(border)
        .title(title)
}

pub fn selection_style(focused: bool) -> Style {
    if focused {
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(Color::DarkGray).fg(Color::White)
    }
}

/// The two screens, as named in the top bar.
const MODES: [&str; 2] = [" Workspace ", " Statistics (S) "];
const BRAND: &str = " issues-board ";

/// Where the mode names sit in the top bar, for the mouse.
fn mode_areas(header: Rect) -> [Rect; 2] {
    let first = header.x + BRAND.len() as u16 + 1;
    let second = first + MODES[0].len() as u16 + 1;
    [(first, MODES[0]), (second, MODES[1])]
        .map(|(x, name)| Rect::new(x, header.y, name.len() as u16, 1).intersection(header))
}

fn draw_header(f: &mut Frame, app: &App, area: Rect, frame: usize) {
    let bar = Style::default().bg(Color::Blue).fg(Color::White);
    let statistics = app.statistics_open();
    let mode = |index: usize| {
        let style = if (index == 1) == statistics {
            Style::default()
                .bg(Color::White)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else {
            bar.bg(Color::DarkGray)
        };
        Span::styled(MODES[index], style)
    };
    let mut left = vec![
        Span::styled(BRAND, bar.bg(Color::Magenta).add_modifier(Modifier::BOLD)),
        Span::styled(" ", bar),
        mode(0),
        Span::styled(" ", bar),
        mode(1),
        Span::styled(
            if app.detached() {
                " no repository (R) ".to_string()
            } else {
                format!(" {} ", clean(&app.gh.repo))
            },
            bar.add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" branch: {} ", clean(&app.files_ref)), bar),
    ];
    if !app.staged.is_empty() {
        left.push(Span::styled(
            format!(" {} staged ", app.staged.len()),
            bar.bg(Color::Yellow).fg(Color::Black),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(left)).style(bar), area);
    if app.busy > 0 {
        let text = format!("{} working ", SPINNER[frame % SPINNER.len()]);
        let w = (text.width() as u16).min(area.width);
        let at = Rect::new(area.right() - w, area.y, w, 1);
        f.render_widget(Paragraph::new(text).style(bar), at);
    }
}

fn draw_nav(f: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == Focus::Nav;
    let narrow = area.width < 20;
    let items: Vec<ListItem> = Section::ALL
        .iter()
        .map(|&s| {
            let title = match s {
                Section::Pulls if narrow => "Pulls",
                Section::Runs if narrow => "Runs",
                _ => s.title(),
            };
            let mut spans = vec![
                Span::styled(
                    format!("{} ", s.index() + 1),
                    Style::default().fg(Color::Yellow),
                ),
                Span::raw(title),
            ];
            if s == Section::Files && !app.staged.is_empty() {
                spans.push(Span::styled(" *", Style::default().fg(Color::Yellow)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let list = List::new(items)
        .block(pane_block(" Navigate ", focused))
        .highlight_style(selection_style(focused));
    let mut state = ListState::default().with_selected(Some(app.section.index()));
    f.render_stateful_widget(list, area, &mut state);
}

fn list_title(app: &App) -> String {
    let mut title = format!(" {}", app.section.title());
    match app.section {
        Section::Issues => title.push_str(&format!(" · {}", ISSUE_STATES[app.issue_state])),
        Section::Pulls => title.push_str(&format!(" · {}", PULL_STATES[app.pull_state])),
        Section::Runners => {
            title.push_str(&format!(" · {}", RUNNER_STATES[app.runner_state]));
            let marked = app.marked_runners().len();
            if marked > 0 {
                title.push_str(&format!(" · {marked} marked"));
            }
            let hidden = app.hidden_marks();
            if hidden > 0 {
                title.push_str(&format!(" +{hidden} hidden"));
            }
        }
        Section::Roadmap => {
            if let Some(doc) = &app.roadmap.doc {
                title.push_str(&format!(" · {} areas", doc.areas.len()));
                let updated = doc.updated();
                if !updated.is_empty() {
                    title.push_str(&format!(" · updated {}", clean(&updated)));
                }
            }
        }
        Section::Runs => {
            if let Some((_, name)) = &app.run_filter {
                title.push_str(&format!(" · {}", clean(name)));
            }
        }
        _ => {}
    }
    let pane = app.pane();
    if pane.loaded {
        let more = if pane.paging.has_more() { "+" } else { "" };
        title.push_str(&format!(" ({}{more})", app.visible(app.section).len()));
    }
    if !pane.filter.is_empty() {
        title.push_str(&format!(" /{}", pane.filter));
    }
    title.push(' ');
    title
}

/// Says under a paged list whether there is more of it.
fn list_footer(app: &App) -> Option<&'static str> {
    let pane = app.pane();
    let unpaged = matches!(
        app.section,
        Section::Files | Section::Labels | Section::Roadmap
    );
    if unpaged || !pane.loaded {
        None
    } else if pane.paging.loading {
        Some(" Loading the next 100… ")
    } else if pane.paging.has_more() {
        Some(" more below: go past the end, or M ")
    } else if pane.error.is_none() && !pane.loading {
        Some(" end of list ")
    } else {
        None
    }
}

fn row(app: &App, i: usize) -> Line<'static> {
    let dim = Style::default().fg(Color::DarkGray);
    let number = |n: u64| Span::styled(format!("#{n:<5} "), Style::default().fg(Color::Yellow));
    let dots = |labels: &[crate::gh::Label]| -> Vec<Span<'static>> {
        labels
            .iter()
            .map(|l| {
                Span::styled(
                    format!(" [{}]", clean(&l.name)),
                    Style::default().fg(label_color(&l.color)),
                )
            })
            .collect()
    };
    match app.section {
        Section::Issues => {
            let x = &app.issues[i];
            let mut spans = vec![state_mark(&x.state, false), number(x.number)];
            spans.push(Span::raw(clean(&x.title)));
            spans.extend(dots(&x.labels));
            Line::from(spans)
        }
        Section::Pulls => {
            let x = &app.pulls[i];
            let mut spans = vec![state_mark(&x.state, x.is_draft), number(x.number)];
            spans.push(Span::raw(clean(&x.title)));
            spans.extend(dots(&x.labels));
            Line::from(spans)
        }
        Section::Runs => {
            let x = &app.runs[i];
            Line::from(vec![
                outcome_mark(x.outcome()),
                Span::raw(clean(&x.display_title)),
                Span::styled(
                    format!(
                        "  {} · {} · {}",
                        clean(&x.workflow_name),
                        clean(&x.head_branch),
                        ago(&x.created_at)
                    ),
                    dim,
                ),
            ])
        }
        Section::Workflows => {
            let x = &app.workflows[i];
            let mark = if x.state == "active" {
                Span::styled("● ", Style::default().fg(Color::Green))
            } else {
                Span::styled("○ ", dim)
            };
            Line::from(vec![
                mark,
                Span::raw(clean(&x.name)),
                Span::styled(format!("  {}", clean(&x.path)), dim),
            ])
        }
        Section::Labels => {
            let x = &app.labels[i];
            Line::from(vec![
                Span::styled("■ ", Style::default().fg(label_color(&x.color))),
                Span::raw(clean(&x.name)),
                Span::styled(
                    format!("  {}", clean(x.description.as_deref().unwrap_or(""))),
                    dim,
                ),
            ])
        }
        Section::Files => {
            let x = &app.file_rows[i];
            let icon = match (x.is_dir, app.expanded.contains(&x.path)) {
                (true, true) => "▾ ",
                (true, false) => "▸ ",
                _ => "  ",
            };
            let staged = app.staged.get(&x.path);
            let style = match staged {
                Some(c) if c.content.is_none() => Style::default()
                    .fg(Color::Red)
                    .add_modifier(Modifier::CROSSED_OUT),
                Some(c) if c.original_sha.is_none() => Style::default().fg(Color::Green),
                Some(_) => Style::default().fg(Color::Yellow),
                None if x.is_dir => Style::default().fg(Color::Cyan),
                None => Style::default(),
            };
            let mut spans = vec![
                Span::raw("  ".repeat(x.depth)),
                Span::styled(icon, dim),
                Span::styled(clean(&x.name), style),
            ];
            if staged.is_some() {
                spans.push(Span::styled(" *", Style::default().fg(Color::Yellow)));
            }
            Line::from(spans)
        }
        Section::Runners => {
            let r = &app.runners[i];
            let mut line = runners::row(r);
            let marked = app.runner_labels.marked.contains(&r.id);
            let mark = if marked { "✚ " } else { "  " };
            line.spans
                .insert(0, Span::styled(mark, Style::default().fg(Color::Magenta)));
            line
        }
        Section::Roadmap => roadmap::row(app, i),
    }
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::List;
    let visible = app.visible(app.section);
    let mut block = pane_block(list_title(app), focused);
    if let Some(footer) = list_footer(app) {
        block = block.title_bottom(footer);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    if visible.is_empty() {
        let pane = app.pane();
        let (text, color) = match &pane.error {
            Some(e) => (
                format!("{}\n\nPress r to retry.", clean_block(e)),
                Color::Red,
            ),
            None if pane.loading => ("Loading…".to_string(), Color::DarkGray),
            None if !pane.filter.is_empty() => (
                if pane.paging.has_more() {
                    "Nothing loaded matches. M loads more; Esc clears the filter.".to_string()
                } else {
                    "Nothing matches. Esc clears the filter.".to_string()
                },
                Color::DarkGray,
            ),
            None if app.section == Section::Runners => (runners::empty_text(app), Color::DarkGray),
            None if app.section == Section::Roadmap => (roadmap::empty_text(app), Color::DarkGray),
            None => (
                "Nothing here. Press a for actions.".to_string(),
                Color::DarkGray,
            ),
        };
        f.render_widget(
            Paragraph::new(text)
                .style(Style::default().fg(color))
                .wrap(ratatui::widgets::Wrap { trim: false }),
            inner,
        );
        return;
    }
    let selected = app.pane().selected.min(visible.len() - 1);
    let height = inner.height.max(1) as usize;
    // Scroll only as far as needed, and only build the rows that are on screen.
    let mut offset = app.pane().offset.min(visible.len().saturating_sub(height));
    if selected < offset {
        offset = selected;
    } else if selected >= offset + height {
        offset = selected + 1 - height;
    }
    app.pane_mut().offset = offset;
    app.pane_mut().selected = selected;
    let items: Vec<ListItem> = visible
        .iter()
        .skip(offset)
        .take(height)
        .map(|&i| ListItem::new(row(app, i)))
        .collect();
    let list = List::new(items).highlight_style(selection_style(focused));
    let mut state = ListState::default().with_selected(Some(selected - offset));
    f.render_stateful_widget(list, inner, &mut state);
}

fn clean_block(s: &str) -> String {
    crate::render::sanitize(s)
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let line = if app.filtering {
        Line::from(vec![
            Span::styled(
                " Filter: ",
                Style::default().fg(Color::Black).bg(Color::Yellow),
            ),
            Span::raw(format!(" {}", app.pane().filter)),
            Span::styled(" ", Style::default().add_modifier(Modifier::REVERSED)),
            Span::styled(
                "  Enter keeps · Esc clears",
                Style::default().fg(Color::DarkGray),
            ),
        ])
    } else if let Some((text, tone, _)) = &app.status {
        let color = match tone {
            Tone::Info => Color::Cyan,
            Tone::Good => Color::Green,
            Tone::Bad => Color::Red,
        };
        Line::styled(format!(" {}", clean(text)), Style::default().fg(color))
    } else if let Some(e) = &app.pane().error {
        Line::styled(format!(" {}", clean(e)), Style::default().fg(Color::Red))
    } else {
        let paused = app.auto_paused().filter(|_| app.section == Section::Runs);
        if let Some(why) = paused {
            let text = format!(" Automatic refresh paused: {why}");
            f.render_widget(
                Paragraph::new(text).style(Style::default().fg(Color::Yellow)),
                area,
            );
            return;
        }
        let view = match (app.section, app.log_view) {
            (Section::Runs, LogView::Failed) => " Showing the log of failed steps (v changes view)",
            (Section::Runs, LogView::Full) => " Showing the full log (v changes view)",
            _ => "",
        };
        Line::styled(view, Style::default().fg(Color::DarkGray))
    };
    f.render_widget(Paragraph::new(line), area);
}

/// A row of key hints; whatever does not fit is left out, so order matters.
pub fn hint_bar<'a>(hints: impl Iterator<Item = (String, &'a str)>, width: u16) -> Line<'static> {
    let key = Style::default().fg(Color::Black).bg(Color::Cyan);
    let text = Style::default().fg(Color::Gray);
    let mut spans = Vec::new();
    let mut used = 0;
    for (k, label) in hints {
        let label = label.split([':', '(']).next().unwrap_or(label).trim();
        let w = k.width() + label.width() + 4;
        if used + w > width as usize {
            break;
        }
        used += w;
        spans.push(Span::styled(format!(" {k} "), key));
        spans.push(Span::styled(format!(" {label} "), text));
    }
    Line::from(spans)
}

fn draw_hints(f: &mut Frame, app: &App, area: Rect) {
    let fixed = [
        ("S", "statistics"),
        ("?", "help"),
        (",", "settings"),
        ("Tab", "pane"),
        ("↑↓", "move"),
        ("a", "actions"),
        ("q", "quit"),
    ];
    let commands = app.commands();
    let extra: Vec<(String, &str)> = commands
        .iter()
        .filter(|(k, _, _)| !"S?,q".contains(*k))
        .map(|(k, label, _)| (k.to_string(), *label))
        .collect();
    let all = fixed.iter().map(|&(k, l)| (k.to_string(), l)).chain(extra);
    f.render_widget(Paragraph::new(hint_bar(all, area.width)), area);
}

/// The text of a roadmap row, for the tests with a fake `gh` (Unix only).
#[cfg(all(test, unix))]
pub fn roadmap_row_text(app: &App, i: usize) -> String {
    roadmap::row(app, i)
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect()
}

#[cfg(all(test, unix))]
pub use roadmap::empty_text as roadmap_empty_text;
