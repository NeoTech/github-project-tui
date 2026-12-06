//! Keyboard, mouse and paste handling.

use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Position;
use ratatui_textarea::CursorMove;

use crate::gh::commit::Change;
use crate::modal::{Editor, FieldKind, Form, Modal, ModalKind, Picker};
use crate::workflow;

use super::{App, Focus, Section, Tone};

const PAGE: isize = 10;

/// Windows reports AltGr as Ctrl+Alt, which would swallow `@ { [ ]` and friends
/// on many European keyboards.
fn fix_altgr(mut key: KeyEvent) -> KeyEvent {
    let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if cfg!(windows)
        && key.modifiers.contains(both)
        && let KeyCode::Char(c) = key.code
        && !c.is_ascii_alphabetic()
    {
        key.modifiers.remove(both);
    }
    key
}

/// The character a key would type, if it is plain text input.
fn typed(event: &Event) -> Option<char> {
    let Event::Key(key) = event else { return None };
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && !cfg!(windows)
    {
        return None;
    }
    match key.code {
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::ALT) => Some(c),
        KeyCode::Enter => Some('\n'),
        KeyCode::Tab => Some('\t'),
        _ => None,
    }
}

/// Windows consoles deliver a paste as a burst of keystrokes. Turning such a burst
/// back into a paste stops pasted letters from running commands or triggering
/// auto-indent. A held key (all characters equal) is left alone.
pub fn join_pastes(events: Vec<Event>) -> Vec<Event> {
    fn flush(run: &mut Vec<Event>, out: &mut Vec<Event>) {
        let text: String = run.iter().filter_map(typed).collect();
        let first = text.chars().next();
        if text.chars().count() >= 3 && text.chars().any(|c| Some(c) != first) {
            out.push(Event::Paste(text));
            run.clear();
        } else {
            out.append(run);
        }
    }
    let (mut run, mut out) = (Vec::new(), Vec::new());
    for event in events {
        if matches!(&event, Event::Key(k) if k.kind == KeyEventKind::Release) {
            continue;
        }
        if typed(&event).is_some() {
            run.push(event);
        } else {
            flush(&mut run, &mut out);
            out.push(event);
        }
    }
    flush(&mut run, &mut out);
    out
}

impl App {
    pub fn handle(&mut self, event: Event) {
        match event {
            // Windows also reports key releases.
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(fix_altgr(key)),
            Event::Mouse(mouse) => self.mouse(mouse),
            Event::Paste(text) => self.paste(&text),
            _ => {}
        }
    }

    fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let one_line = text.trim_end_matches('\n').replace('\n', " ");
        match self.modals.last_mut().map(|m| &mut m.kind) {
            Some(ModalKind::Editor(e)) if !e.preview => {
                e.area.insert_str(&text);
            }
            Some(ModalKind::Form(f)) if !f.busy => {
                if let Some(field) = f.fields.get_mut(f.focus) {
                    field.end_completion();
                    match &mut field.kind {
                        FieldKind::Line(a) => {
                            a.insert_str(&one_line);
                            f.dirty = true;
                        }
                        FieldKind::Area(a) => {
                            a.insert_str(&text);
                            f.dirty = true;
                        }
                        _ => {}
                    }
                }
            }
            Some(ModalKind::Picker(p)) => {
                p.filter.push_str(&one_line);
                p.selected = 0;
            }
            None if self.filtering => {
                self.pane_mut().filter.push_str(&one_line);
                self.filter_changed();
            }
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Ctrl+C must still work if a request hangs behind a locked dialog.
        let locked = self.modals.last().is_some_and(|m| match &m.kind {
            ModalKind::Form(f) => f.busy,
            ModalKind::Picker(p) => p.busy,
            _ => false,
        });
        if locked && ctrl && key.code == KeyCode::Char('c') {
            self.request_quit();
            return;
        }
        if let Some(modal) = self.modals.pop() {
            self.modal_key(modal, key);
            self.rendered = None;
            return;
        }
        if ctrl && key.code == KeyCode::Char('c') {
            self.request_quit();
            return;
        }
        if self.filtering {
            self.filter_key(key);
            return;
        }
        match key.code {
            KeyCode::Tab => self.cycle_focus(1),
            KeyCode::BackTab => self.cycle_focus(-1),
            KeyCode::Left | KeyCode::Char('h') => self.left(),
            KeyCode::Right | KeyCode::Char('l') => self.right(),
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::PageUp => self.step(-PAGE),
            KeyCode::PageDown => self.step(PAGE),
            KeyCode::Char('u') if ctrl => self.step(-PAGE),
            KeyCode::Char('d') if ctrl => self.step(PAGE),
            KeyCode::Home | KeyCode::Char('g') => self.step(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.step(isize::MAX / 2),
            KeyCode::Enter => {
                if self.focus == Focus::Nav {
                    self.focus = Focus::List;
                } else {
                    self.activate();
                }
            }
            KeyCode::Esc => self.back(),
            KeyCode::Char(' ') | KeyCode::Char('a') => self.open_menu(),
            KeyCode::Char(c @ '1'..='8') => {
                self.show_section(Section::ALL[c as usize - '1' as usize]);
                self.focus = Focus::List;
            }
            KeyCode::Char(c) if !ctrl => {
                if let Some(&(_, _, cmd)) = self.commands().iter().find(|e| e.0 == c) {
                    self.perform(cmd);
                }
            }
            _ => {}
        }
    }

    fn filter_changed(&mut self) {
        self.pane_mut().selected = 0;
        self.pane_mut().offset = 0;
        if self.section == Section::Files {
            self.rebuild_files();
        }
    }

    fn filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => self.filtering = false,
            KeyCode::Esc => {
                self.filtering = false;
                self.pane_mut().filter.clear();
                self.filter_changed();
            }
            KeyCode::Backspace => {
                self.pane_mut().filter.pop();
                self.filter_changed();
            }
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.pane_mut().filter.push(c);
                self.filter_changed();
            }
            _ => {}
        }
    }

    fn cycle_focus(&mut self, step: i32) {
        let order = [Focus::Nav, Focus::List, Focus::Detail];
        let now = order.iter().position(|&f| f == self.focus).unwrap_or(1) as i32;
        self.focus = order[(now + step).rem_euclid(3) as usize];
    }

    fn left(&mut self) {
        match self.focus {
            Focus::Detail => self.focus = Focus::List,
            Focus::List => {
                if self.section == Section::Roadmap && self.toggle_area(Some(false)) {
                    return;
                }
                if self.section == Section::Files
                    && let Some(row) = self.file_row().cloned()
                    && row.is_dir
                    && self.expanded.contains(&row.path)
                {
                    self.toggle_dir(&row.path);
                    return;
                }
                self.focus = Focus::Nav;
            }
            Focus::Nav => {}
        }
    }

    fn right(&mut self) {
        match self.focus {
            Focus::Nav => self.focus = Focus::List,
            Focus::List => {
                if self.section == Section::Roadmap && self.toggle_area(Some(true)) {
                    return;
                }
                if self.section == Section::Files
                    && let Some(row) = self.file_row().cloned()
                    && row.is_dir
                {
                    if !self.expanded.contains(&row.path) {
                        self.toggle_dir(&row.path);
                    }
                    return;
                }
                self.focus = Focus::Detail;
            }
            Focus::Detail => {}
        }
    }

    fn back(&mut self) {
        if self.focus == Focus::Detail {
            self.focus = Focus::List;
        } else if !self.pane().filter.is_empty() {
            self.pane_mut().filter.clear();
            self.filter_changed();
        } else {
            self.focus = Focus::Nav;
        }
    }

    /// Moves the selection or scrolls, depending on which pane has focus.
    pub(super) fn step(&mut self, delta: isize) {
        match self.focus {
            Focus::Nav => {
                let now = self.section.index() as isize;
                let next = now
                    .saturating_add(delta)
                    .clamp(0, Section::ALL.len() as isize - 1);
                self.show_section(Section::ALL[next as usize]);
            }
            Focus::List => self.select(delta),
            Focus::Detail => {
                // The upper bound depends on the layout and is applied when drawing.
                self.detail_scroll =
                    (self.detail_scroll as isize).saturating_add(delta).max(0) as usize;
            }
        }
    }

    pub(super) fn select(&mut self, delta: isize) {
        let len = self.visible(self.section).len();
        let pane = self.pane_mut();
        let now = pane.selected.min(len.saturating_sub(1)) as isize;
        pane.selected = now
            .saturating_add(delta)
            .clamp(0, len.saturating_sub(1) as isize) as usize;
        if delta > 0 && pane.selected + 1 >= len {
            self.load_more(self.section, false);
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        let wheel = match mouse.kind {
            MouseEventKind::ScrollDown => 3,
            MouseEventKind::ScrollUp => -3,
            _ => 0,
        };
        if self.click_mode(mouse) {
            return;
        }
        if matches!(
            self.modals.last().map(|m| &m.kind),
            Some(ModalKind::Statistics)
        ) {
            self.stats_mouse(mouse, wheel);
            return;
        }
        if let Some(modal) = self.modals.last_mut() {
            match &mut modal.kind {
                ModalKind::Editor(e) if wheel != 0 => {
                    if e.preview {
                        e.preview_scroll = e.preview_scroll.saturating_add_signed(wheel);
                    } else {
                        e.area.scroll((wheel as i16, 0));
                    }
                }
                ModalKind::Message { scroll, .. } | ModalKind::Help { scroll } => {
                    *scroll = scroll.saturating_add_signed(wheel as i16);
                }
                _ => {}
            }
            return;
        }
        let at = Position::new(mouse.column, mouse.row);
        let r = self.regions;
        let target = if r.nav.contains(at) {
            Focus::Nav
        } else if r.list.contains(at) {
            Focus::List
        } else if r.detail.contains(at) {
            Focus::Detail
        } else {
            return;
        };
        if wheel != 0 {
            match target {
                Focus::List => self.select(wheel.signum()),
                Focus::Detail => {
                    self.detail_scroll = self.detail_scroll.saturating_add_signed(wheel)
                }
                Focus::Nav => {}
            }
        } else if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            self.focus = target;
            self.filtering = false;
            // Rows start below the pane's top border.
            let Some(row) = (mouse.row as usize).checked_sub(match target {
                Focus::Nav => r.nav.y as usize + 1,
                _ => r.list.y as usize + 1,
            }) else {
                return;
            };
            match target {
                Focus::Nav => {
                    if let Some(&s) = Section::ALL.get(row) {
                        self.show_section(s);
                    }
                }
                Focus::List => {
                    let index = self.pane().offset + row;
                    if index < self.visible(self.section).len() {
                        let again = self.pane().selected == index;
                        self.pane_mut().selected = index;
                        if self.section == Section::Files {
                            if let Some(r) = self.file_row().filter(|r| r.is_dir) {
                                let path = r.path.clone();
                                self.toggle_dir(&path);
                            }
                        } else if again {
                            self.focus = Focus::Detail;
                        }
                    }
                }
                Focus::Detail => {}
            }
        }
    }

    // ----- dialogs -----

    /// Handles a key for the top dialog, which has been taken off the stack.
    fn modal_key(&mut self, mut modal: Modal, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let id = modal.id;
        // The statistics window stays underneath whatever its keys open.
        if matches!(modal.kind, ModalKind::Statistics) {
            self.modals.push(modal);
            self.stats_key(id, key);
            return;
        }
        match &mut modal.kind {
            ModalKind::Statistics => {}
            ModalKind::RunnerToken(dialog) => {
                if !self.token_key(dialog, key) {
                    return;
                }
            }
            ModalKind::Help { scroll } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                _ => return,
            },
            ModalKind::Message { scroll, .. } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll += 10,
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return,
                _ => {}
            },
            ModalKind::Confirm {
                on_yes,
                on_no,
                scroll,
                unseen,
                ..
            } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown | KeyCode::Char(' ') => *scroll = scroll.saturating_add(10),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::End => *scroll = u16::MAX,
                KeyCode::Home => *scroll = 0,
                // Nothing is agreed to unseen: `y` first shows the rest.
                KeyCode::Char('y') | KeyCode::Char('Y') if unseen.is_some_and(|n| n > 0) => {
                    self.say(Tone::Info, "Scroll to the end first (↓ / PgDn), then y");
                }
                // Enter is deliberately not accepted: it is too easy to press twice.
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    let yes = on_yes.clone();
                    yes(self);
                    return;
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    if let Some(no) = on_no.clone() {
                        no(self);
                    }
                    return;
                }
                KeyCode::Esc => return,
                _ => {}
            },
            ModalKind::Menu {
                items, selected, ..
            } => {
                let chosen = match key.code {
                    KeyCode::Down | KeyCode::Char('j') => {
                        *selected = (*selected + 1) % items.len();
                        None
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        *selected = (*selected + items.len() - 1) % items.len();
                        None
                    }
                    KeyCode::Enter => items.get(*selected).map(|i| i.2),
                    KeyCode::Esc => return,
                    KeyCode::Char(c) => items.iter().find(|i| i.0 == c).map(|i| i.2),
                    _ => None,
                };
                if let Some(cmd) = chosen {
                    self.perform(cmd);
                    return;
                }
            }
            ModalKind::Form(form) => {
                let submit = match form_key(form, key) {
                    Outcome::Keep => false,
                    Outcome::Submit => true,
                    Outcome::Cancel => {
                        if form.dirty && !form.busy {
                            self.modals.push(modal);
                            self.confirm(
                                "Discard input",
                                "Close this form and lose what you typed?",
                                move |app| app.close(id),
                            );
                            return;
                        }
                        return;
                    }
                };
                if submit {
                    let values: Vec<String> = form.fields.iter().map(|f| f.value()).collect();
                    let submit = form.submit.clone();
                    form.error = None;
                    self.modals.push(modal);
                    submit(self, &values, id);
                    return;
                }
            }
            ModalKind::Picker(picker) => match picker_key(picker, key) {
                Outcome::Keep => {}
                Outcome::Cancel => return,
                Outcome::Submit => {
                    let chosen: Vec<String> = if picker.multi {
                        picker
                            .checked
                            .iter()
                            .map(|&i| picker.items[i].value.clone())
                            .collect()
                    } else {
                        picker
                            .visible()
                            .get(picker.selected)
                            .map(|&i| picker.items[i].value.clone())
                            .into_iter()
                            .collect()
                    };
                    let submit = picker.submit.clone();
                    self.modals.push(modal);
                    submit(self, chosen, id);
                    return;
                }
            },
            ModalKind::Editor(editor) => {
                if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('o')) {
                    if self.save_editor(editor) {
                        if key.code == KeyCode::Char('o') {
                            self.commit_form();
                        }
                        return;
                    }
                } else if key.code == KeyCode::Esc {
                    if editor.preview {
                        editor.preview = false;
                    } else if editor.modified() {
                        self.modals.push(modal);
                        self.confirm(
                            "Discard edits",
                            "Close the editor and lose these changes?",
                            move |app| app.close(id),
                        );
                        return;
                    } else {
                        return;
                    }
                } else {
                    editor_key(editor, key);
                }
            }
        }
        self.modals.push(modal);
    }

    /// Stages the editor's content. Returns false if the editor should stay open.
    fn save_editor(&mut self, editor: &mut Editor) -> bool {
        let lower = editor.path.to_lowercase();
        let is_workflow = lower.starts_with(".github/workflows/")
            && (lower.ends_with(".yml") || lower.ends_with(".yaml"));
        if is_workflow
            && let Err(problem) = workflow::validate(&editor.text())
            && editor.warning.as_deref() != Some(&problem)
        {
            editor.warning = Some(problem);
            return false;
        }
        if !editor.modified() {
            self.say(Tone::Info, "No changes to stage");
            return true;
        }
        let change = Change {
            content: Some(editor.content()),
            original_sha: editor.original_sha.clone(),
            mode: editor.mode.clone(),
        };
        self.stage(editor.path.clone(), change);
        self.say(
            Tone::Good,
            format!(
                "Staged {}. Press C under Files to commit & open a PR",
                editor.path
            ),
        );
        true
    }
}

enum Outcome {
    Keep,
    Submit,
    Cancel,
}

fn form_key(form: &mut Form, key: KeyEvent) -> Outcome {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    // A request in flight keeps its form, so that nothing typed is lost if it fails.
    if form.busy {
        return Outcome::Keep;
    }
    if key.code == KeyCode::Esc {
        return Outcome::Cancel;
    }
    if ctrl && key.code == KeyCode::Char('s') {
        return Outcome::Submit;
    }
    let count = form.fields.len() + 1;
    let move_focus = |form: &mut Form, step: usize| {
        if let Some(f) = form.fields.get_mut(form.focus) {
            f.end_completion();
        }
        form.focus = (form.focus + step) % count;
    };
    match key.code {
        KeyCode::Tab => {
            move_focus(form, 1);
            return Outcome::Keep;
        }
        KeyCode::BackTab => {
            move_focus(form, count - 1);
            return Outcome::Keep;
        }
        _ => {}
    }
    let Some(field) = form.fields.get_mut(form.focus) else {
        // The submit button.
        match key.code {
            KeyCode::Enter | KeyCode::Char(' ') => return Outcome::Submit,
            KeyCode::Up => move_focus(form, count - 1),
            KeyCode::Down => move_focus(form, 1),
            _ => {}
        }
        return Outcome::Keep;
    };
    let completes = !field.suggestions.is_empty();
    match &mut field.kind {
        FieldKind::Area(area) => {
            form.dirty |= area.input(key);
        }
        FieldKind::Line(area) => match key.code {
            KeyCode::Up if completes => {
                field.complete(-1);
                form.dirty = true;
            }
            KeyCode::Down if completes => {
                field.complete(1);
                form.dirty = true;
            }
            KeyCode::Up => move_focus(form, count - 1),
            KeyCode::Down | KeyCode::Enter => move_focus(form, 1),
            // Would insert a line break.
            KeyCode::Char('m') if ctrl => {}
            _ => {
                if area.input(key) {
                    form.dirty = true;
                    field.end_completion();
                }
            }
        },
        FieldKind::Choice(options, index) => match key.code {
            KeyCode::Left => {
                *index = (*index + options.len().max(1) - 1) % options.len().max(1);
                form.dirty = true;
            }
            KeyCode::Right | KeyCode::Char(' ') => {
                *index = (*index + 1) % options.len().max(1);
                form.dirty = true;
            }
            KeyCode::Up => move_focus(form, count - 1),
            KeyCode::Down | KeyCode::Enter => move_focus(form, 1),
            _ => {}
        },
        FieldKind::Toggle(on) => match key.code {
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') => {
                *on = !*on;
                form.dirty = true;
            }
            KeyCode::Up => move_focus(form, count - 1),
            KeyCode::Down | KeyCode::Enter => move_focus(form, 1),
            _ => {}
        },
    }
    Outcome::Keep
}

fn picker_key(p: &mut Picker, key: KeyEvent) -> Outcome {
    if p.busy {
        return Outcome::Keep;
    }
    if key.code == KeyCode::Esc {
        return Outcome::Cancel;
    }
    let len = p.visible().len();
    match key.code {
        KeyCode::Enter if p.allow_new && !p.filter.trim().is_empty() => p.add_typed(),
        KeyCode::Enter => {
            if p.multi || len > 0 {
                return Outcome::Submit;
            }
        }
        KeyCode::Down => p.selected = (p.selected + 1).min(len.saturating_sub(1)),
        KeyCode::Up => p.selected = p.selected.saturating_sub(1),
        KeyCode::PageDown => p.selected = (p.selected + 10).min(len.saturating_sub(1)),
        KeyCode::PageUp => p.selected = p.selected.saturating_sub(10),
        KeyCode::Char(' ') if p.multi => {
            if let Some(&i) = p.visible().get(p.selected)
                && !p.locked.contains(&i)
                && !p.checked.remove(&i)
            {
                p.checked.insert(i);
            }
        }
        KeyCode::Backspace => {
            p.filter.pop();
            p.selected = 0;
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            p.filter.push(c);
            p.selected = 0;
        }
        _ => {}
    }
    Outcome::Keep
}

fn editor_key(e: &mut Editor, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && key.code == KeyCode::Char('t') {
        e.preview = !e.preview;
        e.preview_scroll = e.area.cursor().0.saturating_sub(3);
        return;
    }
    if e.preview {
        let delta: isize = match key.code {
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::PageDown => PAGE,
            KeyCode::PageUp => -PAGE,
            _ => 0,
        };
        e.preview_scroll = e.preview_scroll.saturating_add_signed(delta);
        return;
    }
    e.warning = None;
    match key.code {
        KeyCode::Char('z') if ctrl => {
            e.area.undo();
        }
        KeyCode::Char('y') if ctrl => {
            e.area.redo();
        }
        KeyCode::Home if ctrl => e.area.move_cursor(CursorMove::Top),
        KeyCode::End if ctrl => e.area.move_cursor(CursorMove::Bottom),
        // Carry the indentation over, as YAML and code editing expect.
        KeyCode::Enter => {
            let (row, col) = (e.area.cursor().0, e.area.cursor().1);
            let indent: String = e.area.lines()[row]
                .chars()
                .take(col)
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            e.area.insert_newline();
            e.area.insert_str(indent);
        }
        _ => {
            e.area.input(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str) -> Vec<Event> {
        text.chars()
            .map(|c| {
                let code = if c == '\n' {
                    KeyCode::Enter
                } else {
                    KeyCode::Char(c)
                };
                Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
            })
            .collect()
    }

    #[test]
    fn a_burst_of_keys_becomes_a_paste() {
        assert_eq!(
            join_pastes(keys("Daily\n")),
            [Event::Paste("Daily\n".into())]
        );
        assert_eq!(join_pastes(keys("jjjj")), keys("jjjj"));
        assert_eq!(join_pastes(keys("y")), keys("y"));
    }

    #[test]
    fn pasted_text_runs_no_commands() {
        let mut app = crate::tests::app();
        for event in join_pastes(keys("Daily")) {
            app.handle(event);
        }
        assert!(app.modals.is_empty() && !app.quit);
    }
}
