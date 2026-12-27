//! Dialogs and the full-screen editor.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::App;
use crate::modal::{Editor, FieldKind, Form, ModalKind, Picker, show_cursor};
use crate::render;

use super::detail::wrap;
use super::selection_style;
use super::theme::{clean, label_color};

pub fn draw(f: &mut Frame, app: &mut App) {
    if app
        .modals
        .iter()
        .any(|m| matches!(m.kind, ModalKind::Statistics))
    {
        super::stats::draw(f, app);
    }
    let statistics = app.statistics_open();
    let count = app.modals.len();
    for (i, modal) in app.modals.iter_mut().enumerate() {
        let top = i + 1 == count;
        match &mut modal.kind {
            ModalKind::Form(form) => draw_form(f, form, top),
            ModalKind::Picker(picker) => draw_picker(f, picker),
            ModalKind::Menu {
                title,
                items,
                selected,
            } => {
                let area = centered(f.area(), 52, items.len() as u16 + 2);
                let block = frame_block(title, Color::Cyan).title_bottom(" Enter run · Esc close ");
                let rows: Vec<ListItem> = items
                    .iter()
                    .map(|(k, label, _)| {
                        ListItem::new(Line::from(vec![
                            Span::styled(format!(" {k}  "), Style::default().fg(Color::Yellow)),
                            Span::raw(label.clone()),
                        ]))
                    })
                    .collect();
                f.render_widget(Clear, area);
                let mut state = ListState::default().with_selected(Some(*selected));
                f.render_stateful_widget(
                    List::new(rows)
                        .block(block)
                        .highlight_style(selection_style(true)),
                    area,
                    &mut state,
                );
            }
            ModalKind::Confirm {
                title,
                text,
                on_no,
                scroll,
                unseen,
                ..
            } => {
                let width = 64.min(f.area().width.saturating_sub(2));
                let lines = wrap(
                    render::sanitize(text)
                        .lines()
                        .map(|l| Line::raw(l.to_string()))
                        .collect(),
                    width.saturating_sub(4) as usize,
                );
                let area = centered(f.area(), width, lines.len() as u16 + 4);
                // The text scrolls above a fixed answer line.
                let rows = area.height.saturating_sub(4) as usize;
                let max = lines.len().saturating_sub(rows) as u16;
                *scroll = (*scroll).min(max);
                let left = max - *scroll;
                *unseen = Some(unseen.map_or(left, |n| n.min(left)));
                let mut block = frame_block(title, Color::Yellow);
                if max > 0 {
                    let more = if left > 0 {
                        format!(" ↓ {left} more line(s) · ↑↓ PgUp PgDn scroll ")
                    } else {
                        " end · ↑↓ PgUp PgDn scroll ".into()
                    };
                    block = block.title_bottom(more);
                }
                let inner = block.inner(area).inner(ratatui::layout::Margin::new(1, 0));
                let [text_area, _, answer_area] = Layout::vertical([
                    Constraint::Min(0),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .areas(inner);
                f.render_widget(Clear, area);
                f.render_widget(block, area);
                f.render_widget(Paragraph::new(lines).scroll((*scroll, 0)), text_area);
                let answer = Line::from(vec![
                    Span::styled(" y ", Style::default().bg(Color::Red).fg(Color::White)),
                    Span::raw(" yes    "),
                    Span::styled(" n ", Style::default().bg(Color::DarkGray).fg(Color::White)),
                    Span::raw(" no"),
                    Span::raw(if on_no.is_some() {
                        "    Esc  ask next time"
                    } else {
                        ""
                    }),
                ]);
                f.render_widget(Paragraph::new(answer), answer_area);
            }
            ModalKind::Message {
                title,
                text,
                error,
                scroll,
            } => {
                let width = 80.min(f.area().width.saturating_sub(2));
                let lines = wrap(
                    render::sanitize(text)
                        .lines()
                        .map(|l| Line::raw(l.to_string()))
                        .collect(),
                    width.saturating_sub(4) as usize,
                );
                let area = centered(f.area(), width, lines.len() as u16 + 2);
                let max = lines
                    .len()
                    .saturating_sub(area.height.saturating_sub(2) as usize)
                    as u16;
                *scroll = (*scroll).min(max);
                let color = if *error { Color::Red } else { Color::Cyan };
                let hint = if max > 0 {
                    " ↑↓ PgUp PgDn scroll · Esc close "
                } else {
                    " Esc close "
                };
                let block = frame_block(title, color).title_bottom(hint);
                popup(f, area, block, lines, *scroll);
            }
            ModalKind::Help { scroll } => {
                let lines = help(statistics);
                let area = centered(f.area(), 76, lines.len() as u16 + 2);
                let max = lines
                    .len()
                    .saturating_sub(area.height.saturating_sub(2) as usize)
                    as u16;
                *scroll = (*scroll).min(max);
                let block =
                    frame_block("Help", Color::Cyan).title_bottom(" ↑↓ scroll · Esc close ");
                popup(f, area, block, lines, *scroll);
            }
            ModalKind::Editor(editor) => draw_editor(f, editor, top),
            ModalKind::RunnerToken(dialog) => super::token::draw(f, dialog),
            // Drawn separately, as it needs the whole application state.
            ModalKind::Statistics => {}
        }
    }
}

pub(super) fn centered(screen: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(screen.width);
    let height = height.min(screen.height);
    Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    )
}

pub(super) fn frame_block(title: &str, color: Color) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(color))
        .title(Line::styled(
            format!(" {} ", clean(title)),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ))
}

pub(super) fn popup(f: &mut Frame, area: Rect, block: Block, lines: Vec<Line>, scroll: u16) {
    let inner = block.inner(area).inner(ratatui::layout::Margin::new(1, 0));
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), inner);
}

fn draw_form(f: &mut Frame, form: &mut Form, top: bool) {
    let screen = f.area();
    let areas = form
        .fields
        .iter()
        .filter(|x| matches!(x.kind, FieldKind::Area(_)))
        .count();
    let fixed = (form.fields.len() - areas) as u16 * 3;
    let width = 90.min(screen.width.saturating_sub(2));
    let error: Vec<Line> = match &form.error {
        Some(e) => wrap(
            render::sanitize(e)
                .lines()
                .map(|l| Line::styled(l.to_string(), Style::default().fg(Color::Red)))
                .collect(),
            width.saturating_sub(4) as usize,
        ),
        None => Vec::new(),
    };
    let error_height = (error.len() as u16).min(5);
    let wanted = fixed + areas as u16 * 14 + error_height + 3;
    let area = centered(
        screen,
        width,
        wanted.min(screen.height.saturating_sub(2)).max(8),
    );
    let block = frame_block(&form.title, Color::Cyan)
        .title_bottom(" Tab next · Ctrl+S submit · Esc cancel ");
    let inner = block.inner(area).inner(ratatui::layout::Margin::new(1, 0));
    f.render_widget(Clear, area);
    f.render_widget(block, area);

    let [fields_area, error_area, button_area] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(error_height),
        Constraint::Length(1),
    ])
    .areas(inner);

    // Multi-line fields share whatever the single-line ones leave over.
    let spare = fields_area.height.saturating_sub(fixed);
    let area_height = if areas > 0 {
        (spare / areas as u16).max(5)
    } else {
        0
    };
    let heights: Vec<u16> = form
        .fields
        .iter()
        .map(|x| {
            if matches!(x.kind, FieldKind::Area(_)) {
                area_height
            } else {
                3
            }
        })
        .collect();
    // Scroll whole fields so that the focused one is visible.
    let last = form.focus.min(form.fields.len().saturating_sub(1));
    let mut first = 0;
    while first < last && heights[first..=last].iter().sum::<u16>() > fields_area.height {
        first += 1;
    }
    let mut y = fields_area.y;
    let focus = form.focus;
    for (i, field) in form.fields.iter_mut().enumerate().skip(first) {
        let height = heights[i].min(fields_area.bottom().saturating_sub(y));
        if height < 3 {
            break;
        }
        let rect = Rect::new(fields_area.x, y, fields_area.width, height);
        y += height;
        let focused = top && focus == i && !form.busy;
        let color = if focused {
            Color::Yellow
        } else {
            Color::DarkGray
        };
        let mut hint = clean(&field.hint);
        if focused && !field.suggestions.is_empty() {
            let matches: Vec<&str> = field.matches().into_iter().take(4).collect();
            if !matches.is_empty() {
                hint = format!("↑↓ {}", clean(&matches.join(", ")));
            }
        }
        let mut block = Block::bordered()
            .border_style(Style::default().fg(color))
            .title(format!(" {} ", clean(&field.label)));
        if !hint.is_empty() {
            block = block.title_bottom(Line::styled(
                format!(" {hint} "),
                Style::default().fg(Color::DarkGray),
            ));
        }
        let value_style = if focused {
            selection_style(true)
        } else {
            Style::default()
        };
        match &mut field.kind {
            FieldKind::Line(a) | FieldKind::Area(a) => {
                show_cursor(a, focused);
                a.set_block(block);
                f.render_widget(&**a, rect);
            }
            FieldKind::Choice(options, index) => {
                let value = options.get(*index).map(|s| clean(s)).unwrap_or_default();
                let value = if value.is_empty() {
                    "(unset)".to_string()
                } else {
                    value
                };
                let line = Line::styled(format!("‹ {value} ›"), value_style);
                f.render_widget(Paragraph::new(line).block(block), rect);
            }
            FieldKind::Toggle(on) => {
                let line = Line::styled(if *on { "[x] yes" } else { "[ ] no" }, value_style);
                f.render_widget(Paragraph::new(line).block(block), rect);
            }
        }
    }
    f.render_widget(Paragraph::new(error), error_area);
    let button = if form.busy {
        Line::styled("Working…", Style::default().fg(Color::Yellow))
    } else {
        let style = if top && focus == form.fields.len() {
            Style::default()
                .bg(Color::Green)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green)
        };
        Line::styled(format!("[ {} ]", form.submit_label), style)
    };
    f.render_widget(Paragraph::new(button).centered(), button_area);
}

fn draw_picker(f: &mut Frame, p: &mut Picker) {
    let visible = p.visible();
    let height = (p.items.len() as u16 + 5)
        .min(f.area().height.saturating_sub(4))
        .max(8);
    let area = centered(f.area(), 60, height);
    let hint = if p.allow_new {
        " Space toggle · name+Enter add · Enter apply · Esc "
    } else if p.multi {
        " Space toggle · Enter apply · Esc cancel "
    } else {
        " Enter choose · Esc cancel "
    };
    let block = frame_block(&p.title, Color::Cyan).title_bottom(hint);
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    let [search, list, note] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(if p.error.is_some() || p.busy { 2 } else { 0 }),
    ])
    .areas(inner);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Search: ", Style::default().fg(Color::Yellow)),
            Span::raw(p.filter.clone()),
            Span::styled(" ", Style::default().add_modifier(Modifier::REVERSED)),
        ])),
        search,
    );
    let rows: Vec<ListItem> = visible
        .iter()
        .map(|&i| {
            let item = &p.items[i];
            let mut spans = Vec::new();
            if p.locked.contains(&i) {
                spans.push(Span::styled(" [=] ", Style::default().fg(Color::DarkGray)));
            } else if p.multi {
                spans.push(Span::raw(if p.checked.contains(&i) {
                    " [x] "
                } else {
                    " [ ] "
                }));
            } else {
                spans.push(Span::raw(if p.checked.contains(&i) {
                    " • "
                } else {
                    "   "
                }));
            }
            if let Some(c) = &item.color {
                spans.push(Span::styled("■ ", Style::default().fg(label_color(c))));
            }
            spans.push(Span::raw(clean(&item.label)));
            if p.locked.contains(&i) {
                spans.push(Span::styled(
                    "  set by GitHub, cannot be removed",
                    Style::default().fg(Color::DarkGray),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    p.selected = p.selected.min(visible.len().saturating_sub(1));
    let mut state = ListState::default().with_selected((!visible.is_empty()).then_some(p.selected));
    f.render_stateful_widget(
        List::new(rows).highlight_style(selection_style(true)),
        list,
        &mut state,
    );
    let message = match &p.error {
        Some(e) => Paragraph::new(clean(e)).style(Style::default().fg(Color::Red)),
        None => Paragraph::new("Working…").style(Style::default().fg(Color::Yellow)),
    };
    f.render_widget(message.wrap(Wrap { trim: true }), note);
}

fn draw_editor(f: &mut Frame, e: &mut Editor, top: bool) {
    let area = f.area();
    f.render_widget(Clear, area);
    let [main, note] = Layout::vertical([Constraint::Min(3), Constraint::Length(2)]).areas(area);
    let state = if e.modified() { " [modified]" } else { "" };
    let mode = if e.preview { "Preview" } else { "Edit" };
    let block = Block::bordered()
        .border_type(BorderType::Thick)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Line::styled(
            format!(" {mode}: {}{state} ", clean(&e.path)),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(if e.crlf { " CRLF " } else { " LF " });
    if e.preview {
        let inner = block.inner(main);
        let text = e.text();
        let lower = e.path.to_lowercase();
        let lines = if lower.ends_with(".md") {
            render::markdown(&text)
        } else if lower.ends_with(".yml") || lower.ends_with(".yaml") {
            render::yaml(&text)
        } else {
            render::plain(&text)
        };
        let lines = wrap(lines, inner.width as usize);
        let max = lines.len().saturating_sub(inner.height as usize);
        e.preview_scroll = e.preview_scroll.min(max);
        let shown: Vec<Line> = lines
            .into_iter()
            .skip(e.preview_scroll)
            .take(inner.height as usize)
            .collect();
        f.render_widget(block, main);
        f.render_widget(Paragraph::new(shown), inner);
    } else {
        show_cursor(&mut e.area, top);
        e.area.set_block(block);
        f.render_widget(&e.area, main);
    }
    let (row, col) = (e.area.cursor().0, e.area.cursor().1);
    let first = match &e.warning {
        Some(w) => Line::styled(
            format!(" Invalid YAML: {}. Save again to stage anyway.", clean(w)),
            Style::default().fg(Color::Black).bg(Color::Yellow),
        ),
        None => Line::styled(
            format!(" line {}, column {}", row + 1, col + 1),
            Style::default().fg(Color::DarkGray),
        ),
    };
    let keys = " Ctrl+S stage · Ctrl+O stage & open PR · Ctrl+T preview · Ctrl+Z undo · Ctrl+Y redo · Esc close";
    f.render_widget(
        Paragraph::new(vec![
            first,
            Line::styled(keys, Style::default().fg(Color::Cyan)),
        ]),
        note,
    );
}

const MODES_HELP: &str = "\
# Two screens, named in the top bar
S                  switch between Workspace and Statistics (or click)
,                  settings: refresh rates and gh throttling";

const WORKSPACE_HELP: &str = "\
# Moving around
Tab / Shift+Tab    switch pane (navigation, list, reading)
←→ or h l          pane left or right; open and close folders
↑↓ or j k          move, or scroll the reading pane
PgUp PgDn g G      page, top, bottom
1 … 8              jump to a section
Enter              read the selection, or open its actions
Space or a         action menu for the selection
/                  filter the list      Esc  back / clear
r refresh    q quit
R                  switch repository: yours, organizations, or by name
Mouse: click to focus and select, wheel to scroll
# Issues and pull requests
n new   e edit   c comment   L labels   A assignees   x close/reopen
D delete (a PR cannot be deleted: it is closed and its branch removed)
Pull requests: d diff   v review   m merge   t draft/ready
f state filter   M load more   o open in browser
# Actions
v jobs / failed log / full log    s cancel    x restart
X restart failed jobs    b restart with debug logging    D delete
Workflows: t trigger   e edit   n new   E enable/disable   v runs
Each job of a run shows its runner, or the labels it waits for
# Runners
Self-hosted runners of the repository (needs admin access)
f all / online / offline   M load more
A busy runner shows its job; v goes to that run under Action Runs
n registration token   N removal token (asks first; s shows, t c w copy)
L labels (GitHub's read-only labels stay)   m mark / unmark   U unmark all
Marked runners: + add labels   - remove labels   C remove all custom labels
T copy the labels of the runner under the cursor: add, or replace
Bulk changes and removals list what changes and wait for y (scroll to the end first)
Only marked runners the list shows are changed; hidden marks are left out
# Roadmap (read-only)
, sets its file for this repository: a path in the repository or a
  local file (/… ./… ~/…); also another repository and a branch or tag
Areas in order: ★ active  → next  · later, with percent and bar
✓ the percent reached the target and no P1 is open; the exit
  criteria are a checklist for a person
Percent: closed core issues / core issues, rounded down. Core issues:
  milestone issues with P1-P4, or all of them if fewer than 10 have
  one; parked and [[close]] issues never count
← → or Enter close/open an area   Enter on a row reads it   o browser
A milestone may list pull requests too: merged or closed counts as done
← next: first open issue of the first unfinished milestone
r reads the file and issue states again (waits like auto refresh)
# Files
Enter open folder   e edit   n new   D delete   b branch
Edits are staged. C commits them to a new branch and opens a PR;
your local checkout is never touched.
Editor: Ctrl+S stage   Ctrl+O stage & PR   Ctrl+T preview   Esc close";

const STATISTICS_HELP: &str = "\
# Statistics
Tab, ←→ or 1…8     page
↑↓ PgUp PgDn       scroll; on Now and Board, select
Enter / o          open the selection here / in the browser
r                  refresh now
i                  cycle the auto refresh rate (also in , settings)
s                  sort: priority, oldest, updated, label
f / w              author group / period of 7, 30, 90 days
p / t              filter by person / label
x                  clear filters
R                  switch repository
Esc, q or S        back to the Workspace
# Pages
1 Overview   2 Now        3 Board    4 Priorities
5 Velocity   6 People     7 Labels   8 Community";

/// Help for the screen that is showing, with the way to the other one first.
fn help(statistics: bool) -> Vec<Line<'static>> {
    let sections: &[&str] = if statistics {
        &[MODES_HELP, STATISTICS_HELP]
    } else {
        &[MODES_HELP, WORKSPACE_HELP, STATISTICS_HELP]
    };
    sections
        .iter()
        .flat_map(|s| s.lines())
        .map(|l| match l.strip_prefix("# ") {
            Some(h) => Line::styled(
                h.to_string(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            None => Line::raw(l.to_string()),
        })
        .collect()
}
