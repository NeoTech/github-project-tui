//! Dialog state: forms, pickers, confirmations and the file editor.

use std::collections::BTreeSet;
use std::rc::Rc;

use ratatui::style::{Color, Modifier, Style};
use ratatui_textarea::{CursorMove, TextArea, WrapMode};

use crate::app::App;
use crate::app::commands::Cmd;

pub type FormSubmit = Rc<dyn Fn(&mut App, &[String], u64)>;
pub type PickSubmit = Rc<dyn Fn(&mut App, Vec<String>, u64)>;
pub type Yes = Rc<dyn Fn(&mut App)>;

pub struct Modal {
    pub id: u64,
    pub kind: ModalKind,
}

pub enum ModalKind {
    Form(Form),
    Picker(Picker),
    Menu {
        title: String,
        items: Vec<(char, String, Cmd)>,
        selected: usize,
    },
    Confirm {
        title: String,
        text: String,
        on_yes: Yes,
        /// Called on `n`; without it `n` only closes. `Esc` always only closes.
        on_no: Option<Yes>,
        /// Lines scrolled past; drawing keeps it in range.
        scroll: u16,
        /// Lines not shown yet, once drawn. `y` waits until all have been seen.
        unseen: Option<u16>,
    },
    Message {
        title: String,
        text: String,
        error: bool,
        scroll: u16,
    },
    Editor(Box<Editor>),
    Help {
        scroll: u16,
    },
    /// The full-screen statistics window; its state lives on the app.
    Statistics,
    /// A new runner token; dropped with the dialog.
    RunnerToken(Box<crate::app::TokenDialog>),
}

pub fn text_area(text: &str) -> TextArea<'static> {
    let mut area = TextArea::new(text.split('\n').map(str::to_string).collect());
    area.set_cursor_line_style(Style::default());
    area.set_placeholder_style(Style::default().fg(Color::DarkGray));
    area
}

pub fn show_cursor(area: &mut TextArea<'static>, visible: bool) {
    let style = if visible {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    area.set_cursor_style(style);
}

pub enum FieldKind {
    Line(Box<TextArea<'static>>),
    Area(Box<TextArea<'static>>),
    Choice(Vec<String>, usize),
    Toggle(bool),
}

pub struct Field {
    pub label: String,
    pub hint: String,
    pub kind: FieldKind,
    /// Completions offered by Up/Down on a single-line field.
    pub suggestions: Vec<String>,
    /// What had been typed when completion started, and the current match.
    cycle: Option<(String, usize)>,
}

impl Field {
    fn new(label: &str, kind: FieldKind) -> Self {
        Field {
            label: label.to_string(),
            hint: String::new(),
            kind,
            suggestions: Vec::new(),
            cycle: None,
        }
    }

    pub fn line(label: &str, value: &str) -> Self {
        let mut area = text_area(&value.replace(['\r', '\n'], " "));
        area.move_cursor(CursorMove::End);
        Self::new(label, FieldKind::Line(Box::new(area)))
    }

    pub fn area(label: &str, value: &str) -> Self {
        let mut area = text_area(&value.replace("\r\n", "\n"));
        area.set_wrap_mode(WrapMode::WordOrGlyph);
        Self::new(label, FieldKind::Area(Box::new(area)))
    }

    pub fn choice(label: &str, options: &[&str], selected: &str) -> Self {
        let options: Vec<String> = options.iter().map(|s| s.to_string()).collect();
        let index = options.iter().position(|o| o == selected).unwrap_or(0);
        Self::new(label, FieldKind::Choice(options, index))
    }

    pub fn toggle(label: &str, on: bool) -> Self {
        Self::new(label, FieldKind::Toggle(on))
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn suggest(mut self, suggestions: Vec<String>) -> Self {
        self.suggestions = suggestions;
        self
    }

    pub fn value(&self) -> String {
        match &self.kind {
            FieldKind::Line(a) | FieldKind::Area(a) => a.lines().join("\n"),
            FieldKind::Choice(o, i) => o.get(*i).cloned().unwrap_or_default(),
            FieldKind::Toggle(b) => b.to_string(),
        }
    }

    pub fn matches(&self) -> Vec<&str> {
        let typed = match &self.cycle {
            Some((typed, _)) => typed.clone(),
            None => self.value(),
        }
        .to_lowercase();
        let all = || self.suggestions.iter().map(String::as_str);
        // A complete value is a starting point for browsing, not a filter.
        if all().any(|s| s.to_lowercase() == typed) {
            return all().collect();
        }
        all()
            .filter(|s| s.to_lowercase().contains(&typed))
            .collect()
    }

    pub fn complete(&mut self, step: isize) {
        let matches: Vec<String> = self.matches().into_iter().map(str::to_string).collect();
        if matches.is_empty() {
            return;
        }
        let len = matches.len() as isize;
        let (typed, index) = match self.cycle.take() {
            Some((typed, i)) => (typed, (i as isize + step).rem_euclid(len) as usize),
            None => {
                let typed = self.value();
                let start = match matches.iter().position(|m| *m == typed) {
                    Some(i) => (i as isize + step).rem_euclid(len) as usize,
                    None if step < 0 => (len - 1) as usize,
                    None => 0,
                };
                (typed, start)
            }
        };
        let mut area = text_area(&matches[index]);
        area.move_cursor(CursorMove::End);
        self.kind = FieldKind::Line(Box::new(area));
        self.cycle = Some((typed, index));
    }

    pub fn end_completion(&mut self) {
        self.cycle = None;
    }
}

pub struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    /// Index into `fields`; `fields.len()` is the submit button.
    pub focus: usize,
    pub submit_label: String,
    pub error: Option<String>,
    pub busy: bool,
    pub dirty: bool,
    pub submit: FormSubmit,
}

impl Form {
    pub fn new(
        title: impl Into<String>,
        submit_label: &str,
        fields: Vec<Field>,
        submit: impl Fn(&mut App, &[String], u64) + 'static,
    ) -> Self {
        Form {
            title: title.into(),
            fields,
            focus: 0,
            submit_label: submit_label.to_string(),
            error: None,
            busy: false,
            dirty: false,
            submit: Rc::new(submit),
        }
    }
}

pub struct PickItem {
    pub value: String,
    pub label: String,
    /// Six-digit hex colour, for labels.
    pub color: Option<String>,
}

impl PickItem {
    pub fn plain(value: &str) -> Self {
        PickItem {
            value: value.to_string(),
            label: value.to_string(),
            color: None,
        }
    }
}

pub struct Picker {
    pub title: String,
    pub items: Vec<PickItem>,
    pub checked: BTreeSet<usize>,
    pub multi: bool,
    /// Position within the filtered items.
    pub selected: usize,
    pub filter: String,
    pub error: Option<String>,
    pub busy: bool,
    pub submit: PickSubmit,
    /// Items shown checked that cannot be unchecked.
    pub locked: BTreeSet<usize>,
    /// Enter on typed text adds it as a new checked item instead of applying.
    pub allow_new: bool,
}

impl Picker {
    pub fn new(
        title: impl Into<String>,
        items: Vec<PickItem>,
        multi: bool,
        current: &[String],
        submit: impl Fn(&mut App, Vec<String>, u64) + 'static,
    ) -> Self {
        let checked = items
            .iter()
            .enumerate()
            .filter(|(_, i)| current.contains(&i.value))
            .map(|(n, _)| n)
            .collect();
        Picker {
            title: title.into(),
            items,
            checked,
            multi,
            selected: 0,
            filter: String::new(),
            error: None,
            busy: false,
            submit: Rc::new(submit),
            locked: BTreeSet::new(),
            allow_new: false,
        }
    }

    /// Shows the items whose value is in `values` as checked and fixed.
    pub fn lock(mut self, values: &[String]) -> Self {
        for (n, item) in self.items.iter().enumerate() {
            if values.contains(&item.value) {
                self.locked.insert(n);
                self.checked.insert(n);
            }
        }
        self
    }

    /// Lets the user type a value that is not among the items.
    pub fn allow_new(mut self) -> Self {
        self.allow_new = true;
        self
    }

    /// Checks the item named by the typed text, adding it if there is none, and
    /// clears the text. Locked items are left as they are.
    pub fn add_typed(&mut self) {
        let name = self.filter.trim().to_string();
        if name.is_empty() {
            return;
        }
        let found = self
            .items
            .iter()
            .position(|i| i.value.eq_ignore_ascii_case(&name));
        let index = found.unwrap_or_else(|| {
            self.items.push(PickItem::plain(&name));
            self.items.len() - 1
        });
        self.checked.insert(index);
        self.filter.clear();
        self.selected = self.visible().iter().position(|&i| i == index).unwrap_or(0);
    }

    pub fn visible(&self) -> Vec<usize> {
        let needle = self.filter.to_lowercase();
        (0..self.items.len())
            .filter(|&i| self.items[i].label.to_lowercase().contains(&needle))
            .collect()
    }
}

pub struct Editor {
    pub path: String,
    pub area: TextArea<'static>,
    /// Text as it was when the editor opened.
    pub opened_with: String,
    pub original_sha: Option<String>,
    pub mode: String,
    pub crlf: bool,
    pub preview: bool,
    pub preview_scroll: usize,
    /// A warning that must be acknowledged by saving a second time.
    pub warning: Option<String>,
}

impl Editor {
    pub fn new(path: &str, text: &str, original_sha: Option<String>, mode: &str) -> Self {
        let newlines = text.matches('\n').count();
        let crlf = newlines > 0 && text.matches("\r\n").count() == newlines;
        let normal = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text.to_string()
        };
        let mut area = text_area(&normal);
        area.set_line_number_style(Style::default().fg(Color::DarkGray));
        area.set_cursor_line_style(Style::default().add_modifier(Modifier::UNDERLINED));
        area.set_max_histories(500);
        let lower = path.to_lowercase();
        let yaml = lower.ends_with(".yml") || lower.ends_with(".yaml");
        let tabs = normal.lines().any(|l| l.starts_with('\t'));
        area.set_hard_tab_indent(tabs && !yaml);
        area.set_tab_length(if yaml || lower.ends_with(".json") {
            2
        } else {
            4
        });
        Editor {
            path: path.to_string(),
            area,
            opened_with: normal,
            original_sha,
            mode: mode.to_string(),
            crlf,
            preview: false,
            preview_scroll: 0,
            warning: None,
        }
    }

    pub fn text(&self) -> String {
        self.area.lines().join("\n")
    }

    /// The content to commit, with the file's original line endings.
    pub fn content(&self) -> String {
        if self.crlf {
            self.text().replace('\n', "\r\n")
        } else {
            self.text()
        }
    }

    pub fn modified(&self) -> bool {
        self.text() != self.opened_with
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_preserves_line_endings() {
        for text in ["a\r\nb\r\n", "a\nb", "a\nb\n", "", "mixed\r\nends\n"] {
            let editor = Editor::new("f.txt", text, None, "100644");
            assert_eq!(editor.content(), text);
            assert!(!editor.modified());
        }
    }

    #[test]
    fn completion_cycles_through_matches() {
        let mut f = Field::line("branch", "fea").suggest(vec![
            "main".into(),
            "feature/a".into(),
            "feature/b".into(),
        ]);
        f.complete(1);
        assert_eq!(f.value(), "feature/a");
        f.complete(1);
        assert_eq!(f.value(), "feature/b");
        f.complete(1);
        assert_eq!(f.value(), "feature/a");
    }
}
