//! State and input of the statistics window.

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use crate::gh::{Issue, PullRequest, Run};
use crate::modal::{ModalKind, PickItem, Picker};
use crate::stats::{self, Audience, Filter, Item, Live, Snapshot, View};

use super::{App, Focus, Section, Tone};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatsPage {
    #[default]
    Overview,
    Now,
    Board,
    Priorities,
    Velocity,
    People,
    Labels,
    Community,
}

impl StatsPage {
    pub const ALL: [StatsPage; 8] = [
        StatsPage::Overview,
        StatsPage::Now,
        StatsPage::Board,
        StatsPage::Priorities,
        StatsPage::Velocity,
        StatsPage::People,
        StatsPage::Labels,
        StatsPage::Community,
    ];

    pub fn name(self) -> &'static str {
        match self {
            StatsPage::Overview => "Overview",
            StatsPage::Now => "Now",
            StatsPage::Board => "Board",
            StatsPage::Priorities => "Priorities",
            StatsPage::Velocity => "Velocity",
            StatsPage::People => "People",
            StatsPage::Labels => "Labels",
            StatsPage::Community => "Community",
        }
    }
}

/// Something on the Now page that can be opened.
#[derive(Debug, Clone)]
pub enum Target {
    Pull(Item),
    Run(Run),
}

/// An item to keep in its list after jumping to it from this window.
#[derive(Debug, Clone)]
pub enum Pinned {
    Item(Item),
    Run(Run),
}

#[derive(Default)]
pub struct StatsState {
    pub live: Option<Live>,
    pub live_loading: bool,
    pub live_error: Option<String>,
    /// When live data was last asked for.
    asked: Option<Instant>,
    /// Selected entry on the Now page.
    pub live_at: usize,
    /// The entries of the Now page as last drawn.
    pub targets: Vec<Target>,
    drawn_second: u64,
    pub snapshot: Option<Snapshot>,
    pub loading: bool,
    /// When the history was last received.
    loaded_at: Option<Instant>,
    /// Items of history received so far.
    pub progress: Arc<AtomicUsize>,
    pub error: Option<String>,
    /// Set after a change on GitHub; the data is fetched again when next shown.
    pub stale: bool,
    pub filter: Filter,
    pub page: StatsPage,
    pub scroll: usize,
    /// Selected column and card on the board.
    pub board_at: (usize, usize),
    /// Where the page tabs were drawn, for the mouse.
    pub tabs: Vec<Rect>,
    generation: u64,
}

impl StatsState {
    pub fn view(&self) -> Option<View<'_>> {
        self.snapshot
            .as_ref()
            .map(|s| View::new(s, &self.filter, stats::now()))
    }

    /// The selected column and card, kept within what the board holds now.
    pub fn board_cursor(&self, board: &[Vec<&Item>; 6]) -> (usize, usize) {
        let column = self.board_at.0.min(board.len() - 1);
        (
            column,
            self.board_at.1.min(board[column].len().saturating_sub(1)),
        )
    }

    pub fn selected_target(&self) -> Option<&Target> {
        self.targets
            .get(self.live_at.min(self.targets.len().saturating_sub(1)))
    }

    fn move_target(&mut self, step: isize) {
        let last = self.targets.len().saturating_sub(1);
        self.live_at = self.live_at.min(last).saturating_add_signed(step).min(last);
    }

    pub fn selected_card(&self) -> Option<Item> {
        if self.page != StatsPage::Board {
            return None;
        }
        let board = self.view()?.board();
        let (column, card) = self.board_cursor(&board);
        board[column].get(card).map(|&i| i.clone())
    }

    fn move_card(&mut self, columns: isize, rows: isize) {
        let Some(view) = self.view() else { return };
        let board = view.board();
        let (column, card) = self.board_cursor(&board);
        let column = column.saturating_add_signed(columns).min(board.len() - 1);
        let card = card
            .saturating_add_signed(rows)
            .min(board[column].len().saturating_sub(1));
        self.board_at = (column, card);
    }

    fn show(&mut self, page: StatsPage) {
        self.page = page;
        self.scroll = 0;
    }

    fn turn(&mut self, step: isize) {
        let len = StatsPage::ALL.len() as isize;
        self.show(StatsPage::ALL[(self.page as isize + step).rem_euclid(len) as usize]);
    }

    fn changed(&mut self) {
        self.board_at.1 = 0;
        self.live_at = 0;
        self.scroll = 0;
    }
}

const EVERY: &str = "(all)";

fn state_name(item: &Item) -> &'static str {
    match item.state {
        stats::State::Open => "OPEN",
        stats::State::Merged => "MERGED",
        _ => "CLOSED",
    }
}

impl App {
    pub fn statistics_open(&self) -> bool {
        self.modals
            .iter()
            .any(|m| matches!(m.kind, ModalKind::Statistics))
    }

    /// Handles a click on a mode name in the top bar. False if it hit neither.
    pub fn click_mode(&mut self, mouse: MouseEvent) -> bool {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return false;
        }
        let at = Position::new(mouse.column, mouse.row);
        let Some(mode) = self.regions.modes.iter().position(|r| r.contains(at)) else {
            return false;
        };
        // Other dialogs must be dealt with first, so nothing typed is lost.
        match self.modals.last() {
            None if mode == 1 => self.open_stats(),
            Some(m) if mode == 0 && matches!(m.kind, ModalKind::Statistics) => self.modals.clear(),
            _ => {}
        }
        true
    }

    pub fn open_stats(&mut self) {
        if self.detached() {
            self.open_switcher();
            return;
        }
        self.open(ModalKind::Statistics);
        let outdated = self.stats.stale;
        // History is expensive, so it is reused for a while; `r` forces a reload.
        let keep = self.settings.history_minutes * 60;
        let expired = keep > 0
            && self
                .stats
                .loaded_at
                .is_some_and(|t| t.elapsed().as_secs() >= keep);
        if !self.stats.loading && (self.stats.snapshot.is_none() || expired) {
            self.load_stats();
        }
        let old = self.stats.asked.is_none_or(|t| t.elapsed().as_secs() >= 15);
        if self.stats.live.is_none() || outdated || old {
            self.load_live();
        }
    }

    pub fn load_live(&mut self) {
        if self.stats.live_loading {
            return;
        }
        self.stats.live_loading = true;
        self.stats.asked = Some(Instant::now());
        let limit = self.settings.history_items;
        self.spawn(
            move |gh| gh.live(limit),
            |app, result| {
                app.stats.live_loading = false;
                match result {
                    Ok(live) => {
                        app.stats.live = Some(live);
                        app.stats.live_error = None;
                    }
                    Err(e) => {
                        let text = format!("{e:#}");
                        app.note_failure(&text);
                        app.stats.live_error = Some(text);
                    }
                }
            },
        );
    }

    /// Polls live data while it is on screen. Returns true to redraw.
    pub fn tick_stats(&mut self) -> bool {
        if !self.statistics_open() {
            return false;
        }
        let every = self.settings.live_refresh;
        let showing = matches!(self.stats.page, StatsPage::Overview | StatsPage::Now);
        let Some(asked) = self.stats.asked else {
            return false;
        };
        let age = asked.elapsed().as_secs();
        if showing && every > 0 {
            self.watch_quota();
            if age >= every && !self.stats.live_loading && self.auto_paused().is_none() {
                self.load_live();
                return true;
            }
        }
        // The "updated … ago" text moves once a second.
        let changed = showing && age != self.stats.drawn_second;
        self.stats.drawn_second = age;
        changed
    }

    pub fn load_stats(&mut self) {
        self.stats.loading = true;
        self.stats.stale = false;
        self.stats.error = None;
        self.stats.generation += 1;
        let generation = self.stats.generation;
        let longest = stats::WINDOWS[stats::WINDOWS.len() - 1];
        let since = stats::now() - longest * stats::DAY;
        self.stats.progress = Arc::default();
        let progress = self.stats.progress.clone();
        let limit = self.settings.history_items;
        self.spawn(
            move |gh| gh.snapshot(since, limit, &progress),
            move |app, result| {
                if app.stats.generation != generation {
                    return;
                }
                app.stats.loading = false;
                match result {
                    Ok(snapshot) => {
                        app.stats.snapshot = Some(snapshot);
                        app.stats.loaded_at = Some(Instant::now());
                    }
                    Err(e) => {
                        let text = format!("{e:#}");
                        app.note_failure(&text);
                        app.stats.error = Some(text);
                    }
                }
            },
        );
    }

    /// Handles a key while the statistics window (dialog `id`) is on top.
    pub fn stats_key(&mut self, id: u64, key: KeyEvent) {
        let board = self.stats.page == StatsPage::Board;
        let now = self.stats.page == StatsPage::Now;
        let s = &mut self.stats;
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.request_quit()
            }
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('S') => self.close(id),
            KeyCode::Tab => s.turn(1),
            KeyCode::BackTab => s.turn(-1),
            KeyCode::Char(c @ '1'..='8') => s.show(StatsPage::ALL[c as usize - '1' as usize]),
            KeyCode::Left | KeyCode::Char('h') if board => s.move_card(-1, 0),
            KeyCode::Right | KeyCode::Char('l') if board => s.move_card(1, 0),
            KeyCode::Up | KeyCode::Char('k') if board => s.move_card(0, -1),
            KeyCode::Down | KeyCode::Char('j') if board => s.move_card(0, 1),
            KeyCode::PageUp if board => s.move_card(0, -10),
            KeyCode::PageDown if board => s.move_card(0, 10),
            KeyCode::Up | KeyCode::Char('k') if now => s.move_target(-1),
            KeyCode::Down | KeyCode::Char('j') if now => s.move_target(1),
            KeyCode::PageUp if now => s.move_target(-10),
            KeyCode::PageDown if now => s.move_target(10),
            KeyCode::Home | KeyCode::Char('g') if now => s.move_target(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') if now => s.move_target(isize::MAX / 2),
            KeyCode::Char('s') => {
                s.filter.order = s.filter.order.next();
                s.changed();
            }
            KeyCode::Char('i') => {
                let choices = super::preferences::LIVE_CHOICES;
                let next = choices.iter().find(|&&c| c > self.settings.live_refresh);
                // After the longest comes off, then the shortest again.
                self.settings.live_refresh = next.copied().unwrap_or(0);
                self.save_settings();
            }
            KeyCode::Char(',') => self.settings_form(),
            KeyCode::Char('R') => self.open_switcher(),
            KeyCode::Left | KeyCode::Char('h') => s.turn(-1),
            KeyCode::Right | KeyCode::Char('l') => s.turn(1),
            KeyCode::Up | KeyCode::Char('k') => s.scroll = s.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => s.scroll += 1,
            KeyCode::PageUp => s.scroll = s.scroll.saturating_sub(10),
            KeyCode::PageDown => s.scroll += 10,
            KeyCode::Home | KeyCode::Char('g') => s.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => s.scroll = usize::MAX / 2,
            KeyCode::Char('f') => {
                let now = Audience::ALL
                    .iter()
                    .position(|&a| a == s.filter.audience)
                    .unwrap_or(0);
                s.filter.audience = Audience::ALL[(now + 1) % Audience::ALL.len()];
                s.changed();
            }
            KeyCode::Char('w') => {
                s.filter.window = (s.filter.window + 1) % stats::WINDOWS.len();
                s.changed();
            }
            KeyCode::Char('x') => {
                s.filter = Filter {
                    window: s.filter.window,
                    order: s.filter.order,
                    ..Default::default()
                };
                s.changed();
            }
            KeyCode::Char('p') => self.pick_stats_filter(false),
            KeyCode::Char('t') => self.pick_stats_filter(true),
            KeyCode::Char('r') => {
                self.load_live();
                if self.stats.page != StatsPage::Now && !self.stats.loading {
                    self.load_stats();
                }
            }
            KeyCode::Enter => self.jump(id),
            KeyCode::Char('o') => match self.chosen() {
                Some(Pinned::Item(i)) => {
                    self.open_in_browser(if i.pull { "pr" } else { "issue" }, i.number)
                }
                Some(Pinned::Run(r)) => self.open_in_browser("run", r.database_id),
                None => {}
            },
            KeyCode::Char('?') => {
                self.open(ModalKind::Help { scroll: 0 });
            }
            _ => {}
        }
    }

    pub fn stats_mouse(&mut self, mouse: MouseEvent, wheel: isize) {
        if wheel != 0 {
            if self.stats.page == StatsPage::Board {
                self.stats.move_card(0, wheel.signum());
            } else if self.stats.page == StatsPage::Now {
                self.stats.move_target(wheel.signum());
            } else {
                self.stats.scroll = self.stats.scroll.saturating_add_signed(wheel);
            }
        } else if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let at = Position::new(mouse.column, mouse.row);
            if let Some(i) = self.stats.tabs.iter().position(|r| r.contains(at)) {
                self.stats.show(StatsPage::ALL[i]);
            }
        }
    }

    /// The card or entry under the cursor.
    fn chosen(&self) -> Option<Pinned> {
        match self.stats.page {
            StatsPage::Board => self.stats.selected_card().map(Pinned::Item),
            StatsPage::Now => self.stats.selected_target().map(|t| match t {
                Target::Pull(i) => Pinned::Item(i.clone()),
                Target::Run(r) => Pinned::Run(r.clone()),
            }),
            _ => None,
        }
    }

    /// Leaves the window for the selected item, where it can be read and changed.
    fn jump(&mut self, window: u64) {
        let Some(chosen) = self.chosen() else { return };
        self.close(window);
        self.open_pinned(chosen);
    }

    /// Shows an item in its section and reads it, keeping it in the list.
    pub fn open_pinned(&mut self, chosen: Pinned) {
        let section = match &chosen {
            Pinned::Item(i) if i.pull => Section::Pulls,
            Pinned::Item(_) => Section::Issues,
            Pinned::Run(_) => Section::Runs,
        };
        self.panes[section.index()].filter.clear();
        self.pinned = Some(chosen);
        self.section = section;
        self.focus = Focus::Detail;
        if !self.panes[section.index()].loaded {
            self.load(section);
        }
        self.show_pinned(section);
    }

    /// Makes sure the item jumped to is listed and selected, even when the list's
    /// state filter or length limit would leave it out.
    pub fn show_pinned(&mut self, section: Section) {
        let id = match self.pinned.clone() {
            Some(Pinned::Run(run)) if section == Section::Runs => {
                if !self.runs.iter().any(|r| r.database_id == run.database_id) {
                    self.runs.insert(0, run.clone());
                }
                run.database_id
            }
            Some(Pinned::Item(item)) if item.pull && section == Section::Pulls => {
                if !self.pulls.iter().any(|p| p.number == item.number) {
                    let pull = PullRequest {
                        number: item.number,
                        title: item.title.clone(),
                        url: item.url.clone(),
                        state: state_name(&item).into(),
                        is_draft: item.draft,
                        // Unknown until loaded; never offer to delete a branch blindly.
                        is_cross_repository: true,
                        ..Default::default()
                    };
                    self.pulls.insert(0, pull);
                }
                item.number
            }
            Some(Pinned::Item(item)) if !item.pull && section == Section::Issues => {
                if !self.issues.iter().any(|i| i.number == item.number) {
                    let issue = Issue {
                        number: item.number,
                        title: item.title.clone(),
                        url: item.url.clone(),
                        state: state_name(&item).into(),
                        ..Default::default()
                    };
                    self.issues.insert(0, issue);
                }
                item.number
            }
            _ => return,
        };
        self.reselect(section, Some(id.to_string()));
    }

    fn pick_stats_filter(&mut self, by_label: bool) {
        let history = self.stats.snapshot.iter().flat_map(|s| &s.items);
        let open = self.stats.live.iter().flat_map(|l| &l.pulls);
        let items: Vec<&Item> = history.chain(open).collect();
        if items.is_empty() {
            self.say(Tone::Info, "Still loading");
            return;
        }
        let mut values: Vec<&str> = items
            .iter()
            .flat_map(|i| {
                if by_label {
                    i.labels.iter().map(String::as_str).collect::<Vec<_>>()
                } else {
                    std::iter::once(i.author.as_str())
                        .chain(i.assignees.iter().map(String::as_str))
                        .chain(i.closer.as_deref())
                        .collect()
                }
            })
            .filter(|v| !v.is_empty())
            .collect();
        values.sort_by_key(|v| (v.to_lowercase(), *v));
        values.dedup();
        let items: Vec<PickItem> = std::iter::once(EVERY)
            .chain(values)
            .map(PickItem::plain)
            .collect();
        let filter = &self.stats.filter;
        let current = if by_label {
            &filter.label
        } else {
            &filter.person
        };
        let current = [current.clone().unwrap_or_else(|| EVERY.into())];
        let title = if by_label {
            "Filter by label"
        } else {
            "Author, assignee or closer"
        };
        let picker = Picker::new(title, items, false, &current, move |app, chosen, id| {
            app.close(id);
            let value = chosen.into_iter().next().filter(|v| v != EVERY);
            if by_label {
                app.stats.filter.label = value;
            } else {
                app.stats.filter.person = value;
            }
            app.stats.changed();
        });
        self.open(ModalKind::Picker(picker));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::Event;

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    #[test]
    fn both_screens_name_the_mode_and_how_to_switch() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = crate::tests::app();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut screen = |app: &mut App| {
            terminal.draw(|f| crate::ui::draw(f, app, 0)).unwrap();
            let cells = terminal.backend().buffer().content();
            cells.iter().map(|c| c.symbol()).collect::<String>()
        };
        let workspace = screen(&mut app);
        assert!(workspace.contains("Workspace") && workspace.contains("Statistics (S)"));
        assert!(workspace.contains(" S  statistics"));
        press(&mut app, KeyCode::Char('?'));
        assert!(screen(&mut app).contains("switch between Workspace and Statistics"));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('S'));
        let statistics = screen(&mut app);
        assert!(statistics.contains("Workspace") && statistics.contains(" S  workspace"));
        press(&mut app, KeyCode::Char('?'));
        assert!(screen(&mut app).contains("auto refresh"));
        press(&mut app, KeyCode::Esc);
        // Clicking the other name switches back.
        let first = app.regions.modes[0];
        app.handle(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: first.x + 1,
            row: first.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(!app.statistics_open());
    }

    #[test]
    fn window_opens_navigates_and_jumps_to_a_card() {
        let mut app = crate::tests::app();
        app.stats.snapshot = Some(Snapshot {
            items: vec![Item {
                number: 9,
                title: "card".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        app.panes[Section::Issues.index()].loaded = true;
        press(&mut app, KeyCode::Char('S'));
        assert!(matches!(app.modals[0].kind, ModalKind::Statistics));
        press(&mut app, KeyCode::Char('3'));
        assert_eq!(app.stats.page, StatsPage::Board);
        // A picker opens above the window and returns to it.
        press(&mut app, KeyCode::Char('t'));
        assert_eq!(app.modals.len(), 2);
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.modals.len(), 1);
        press(&mut app, KeyCode::Enter);
        assert!(app.modals.is_empty());
        assert_eq!(app.issue().map(|i| i.number), Some(9));
    }
}
