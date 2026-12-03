//! The repository tree, staged edits and the built-in editor.

use std::collections::{BTreeMap, BTreeSet};

use crate::gh::commit::{Change, Proposal};
use crate::modal::{Editor, Field, Form, ModalKind};

use super::{App, Section, Tone};

#[derive(Debug, Clone)]
pub struct FileRow {
    pub path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    /// Blob on the branch; `None` for directories and files not yet committed.
    pub sha: Option<String>,
}

impl App {
    pub fn rebuild_files(&mut self) {
        // path -> blob sha, including files that only exist as staged edits.
        let mut files: BTreeMap<&str, Option<&str>> = self
            .tree
            .tree
            .iter()
            .filter(|e| e.kind == "blob")
            .map(|e| (e.path.as_str(), Some(e.sha.as_str())))
            .collect();
        for path in self.staged.keys() {
            files.entry(path.as_str()).or_insert(None);
        }
        let filter = self.panes[Section::Files.index()].filter.to_lowercase();
        let row = |path: &str, name: &str, depth, is_dir, sha: Option<&str>| FileRow {
            path: path.to_string(),
            name: name.to_string(),
            depth,
            is_dir,
            sha: sha.map(str::to_string),
        };
        let mut rows = Vec::new();
        if filter.is_empty() {
            // Children of every directory: (is_file, name) sorts directories first.
            let mut children: BTreeMap<&str, BTreeSet<(bool, &str)>> = BTreeMap::new();
            for path in files.keys() {
                let mut start = 0;
                for (i, _) in path.match_indices('/') {
                    let parent = &path[..start.max(1) - 1];
                    children
                        .entry(parent)
                        .or_default()
                        .insert((false, &path[..i]));
                    start = i + 1;
                }
                let parent = &path[..start.max(1) - 1];
                children.entry(parent).or_default().insert((true, path));
            }
            let mut stack: Vec<(bool, &str, usize)> = children
                .get("")
                .map(|c| c.iter().rev().map(|&(f, p)| (f, p, 0)).collect())
                .unwrap_or_default();
            while let Some((is_file, path, depth)) = stack.pop() {
                let name = path.rsplit('/').next().unwrap_or(path);
                let sha = if is_file {
                    files.get(path).copied().flatten()
                } else {
                    None
                };
                rows.push(row(path, name, depth, !is_file, sha));
                if !is_file
                    && self.expanded.contains(path)
                    && let Some(c) = children.get(path)
                {
                    stack.extend(c.iter().rev().map(|&(f, p)| (f, p, depth + 1)));
                }
            }
        } else {
            rows.extend(
                files
                    .iter()
                    .filter(|(p, _)| p.to_lowercase().contains(&filter))
                    .map(|(p, sha)| row(p, p, 0, false, *sha)),
            );
        }
        self.file_rows = rows;
        self.rendered = None;
    }

    pub fn toggle_dir(&mut self, path: &str) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_string());
        }
        self.rebuild_files();
    }

    fn mode_of(&self, path: &str) -> Option<&str> {
        self.tree
            .tree
            .iter()
            .find(|e| e.path == path)
            .map(|e| e.mode.as_str())
    }

    fn show_editor(&mut self, editor: Editor) {
        self.open(ModalKind::Editor(Box::new(editor)));
    }

    /// Opens a file on the current branch, preferring its staged version.
    pub fn edit_file(&mut self, path: &str) {
        if let Some(change) = self.staged.get(path) {
            let Some(text) = change.content.clone() else {
                self.say(
                    Tone::Info,
                    "This file is staged for deletion; press u to unstage it",
                );
                return;
            };
            let editor = Editor::new(path, &text, change.original_sha.clone(), &change.mode);
            self.show_editor(editor);
            return;
        }
        let mode = self.mode_of(path).unwrap_or("100644").to_string();
        if mode != "100644" && mode != "100755" {
            self.say(Tone::Bad, "Symbolic links and submodules cannot be edited");
            return;
        }
        let (path, branch) = (path.to_string(), self.files_ref.clone());
        self.say(Tone::Info, format!("Opening {path}…"));
        let wanted = branch.clone();
        let section = self.section;
        self.spawn(
            move |gh| gh.file(&path, &wanted),
            move |app, result| match result {
                // The user may have moved to another branch while this loaded.
                Ok(file)
                    if app.files_ref != branch
                        || app.section != section
                        || !app.modals.is_empty()
                        || app.staged.contains_key(&file.path) => {}
                Ok(file) => {
                    app.status = None;
                    let editor = Editor::new(&file.path, &file.text, Some(file.sha), &mode);
                    app.show_editor(editor);
                }
                Err(e) => app.error("Cannot open file", format!("{e:#}")),
            },
        );
    }

    pub fn new_file_form(&mut self, suggestion: &str, template: &'static str) {
        let form = Form::new(
            format!("New file on {}", self.files_ref),
            "Open editor",
            vec![Field::line("Path", suggestion).hint("relative to the repository root")],
            |app, values, id| {
                let path = values[0].trim().replace('\\', "/");
                let bad = path.is_empty()
                    || path
                        .split('/')
                        .any(|p| p.is_empty() || p == "." || p == ".." || p == ".git");
                let exists = app.staged.contains_key(&path)
                    || app
                        .tree
                        .tree
                        .iter()
                        .any(|e| e.path == path || e.path.starts_with(&format!("{path}/")));
                let problem = if bad {
                    Some("Enter a relative file path")
                } else if exists {
                    Some("That path already exists")
                } else {
                    None
                };
                if let Some(problem) = problem {
                    app.form_error(id, problem);
                    return;
                }
                app.close(id);
                let mut editor = Editor::new(&path, template, None, "100644");
                // A new file is worth staging even if the template is left as is.
                editor.opened_with = String::from("\0");
                app.show_editor(editor);
            },
        );
        self.open(ModalKind::Form(form));
    }

    pub fn stage(&mut self, path: String, change: Change) {
        self.staged.insert(path, change);
        self.rebuild_files();
    }

    pub fn stage_delete(&mut self, path: &str) {
        let Some(entry) = self.tree.tree.iter().find(|e| e.path == path) else {
            // Deleting a file that was only staged just forgets it.
            self.unstage(path);
            return;
        };
        if entry.mode != "100644" && entry.mode != "100755" {
            self.say(
                Tone::Bad,
                "Symbolic links and submodules cannot be deleted here",
            );
            return;
        }
        let original_sha = match self.staged.get(path) {
            Some(change) => change.original_sha.clone(),
            None => Some(entry.sha.clone()),
        };
        let change = Change {
            content: None,
            original_sha,
            mode: entry.mode.clone(),
        };
        self.stage(path.to_string(), change);
        self.say(
            Tone::Info,
            format!("Deletion of {path} staged; press C to commit"),
        );
    }

    pub fn unstage(&mut self, path: &str) {
        if self.staged.remove(path).is_some() {
            let keep = self.selected_id(Section::Files);
            self.rebuild_files();
            self.reselect(Section::Files, keep);
            self.say(Tone::Info, format!("Unstaged {path}"));
        }
    }

    pub fn commit_form(&mut self) {
        if self.staged.is_empty() {
            self.say(
                Tone::Info,
                "Nothing is staged. Edit a file and save it first",
            );
            return;
        }
        let paths: Vec<&str> = self.staged.keys().map(String::as_str).collect();
        let summary = match paths.as_slice() {
            [one] => format!("Update {one}"),
            many => format!("Update {} files", many.len()),
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let body = format!(
            "Files:\n{}",
            paths.iter().map(|p| format!("- {p}\n")).collect::<String>()
        );
        let base = self.files_ref.clone();
        let form = Form::new(
            format!(
                "Commit {} file(s) and open a pull request into {base}",
                paths.len()
            ),
            "Commit & open PR",
            vec![
                Field::line("New branch", &format!("issues-board/edit-{stamp}")),
                Field::line("Commit message", &summary),
                Field::line("PR title", &summary),
                Field::area("PR description", &body),
                Field::toggle("Draft", false),
            ],
            move |app, v, id| {
                let (branch, message, title) = (v[0].trim(), v[1].trim(), v[2].trim());
                if branch.is_empty() || message.is_empty() || title.is_empty() {
                    app.form_error(id, "Branch, commit message and title are required");
                    return;
                }
                let proposal = Proposal {
                    base: base.clone(),
                    branch: branch.to_string(),
                    message: message.to_string(),
                    title: title.to_string(),
                    body: v[3].clone(),
                    draft: v[4] == "true",
                    changes: app.staged.clone().into_iter().collect(),
                };
                app.propose(id, proposal);
            },
        );
        self.open(ModalKind::Form(form));
    }

    fn propose(&mut self, modal: u64, proposal: Proposal) {
        let committed = proposal.changes.clone();
        self.say(Tone::Info, "Committing…");
        self.lock_form(modal);
        self.spawn(
            move |gh| gh.propose(&proposal),
            move |app, result| match result {
                Ok(number) => {
                    // Keep anything that was edited again while the commit ran.
                    for (path, change) in &committed {
                        if app
                            .staged
                            .get(path)
                            .is_some_and(|c| c.content == change.content)
                        {
                            app.staged.remove(path);
                        }
                    }
                    app.close(modal);
                    app.rebuild_files();
                    app.say(Tone::Good, format!("Opened pull request #{number}"));
                    app.after_change(&[Section::Pulls, Section::Files]);
                }
                Err(e) => {
                    app.say(Tone::Bad, "Commit failed; your edits are still staged");
                    let text = format!("{e:#}");
                    if !app.form_error(modal, &text) {
                        app.error("Commit failed", text);
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::TreeEntry;

    fn blob(path: &str) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            mode: "100644".into(),
            kind: "blob".into(),
            sha: "s".into(),
            size: None,
        }
    }

    #[test]
    fn tree_lists_directories_first_and_expands() {
        let mut app = crate::tests::app();
        app.tree.tree = vec![
            blob("README.md"),
            blob(".github/workflows/ci.yml"),
            blob("src/a.rs"),
        ];
        app.rebuild_files();
        let names = |a: &App| {
            a.file_rows
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&app), [".github", "src", "README.md"]);
        app.toggle_dir(".github");
        app.toggle_dir(".github/workflows");
        assert_eq!(
            names(&app),
            [".github", "workflows", "ci.yml", "src", "README.md"]
        );
        assert_eq!(app.file_rows[2].depth, 2);
    }
}
