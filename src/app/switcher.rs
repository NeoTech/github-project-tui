//! The dialogs for moving to another repository: pick an owner, then a repository.

use crate::gh::{Gh, RepoSummary, Scope};
use crate::modal::{Field, Form, ModalKind, PickItem, Picker};

use super::{App, Tone};

const EVERYTHING: &str = "*";
const OWN: &str = "@";
const TYPE: &str = "?";

fn owner_items(login: &str, organizations: &[String]) -> Vec<PickItem> {
    let item = |value: &str, label: String| PickItem {
        value: value.to_string(),
        label,
        color: None,
    };
    let mut items = vec![item(EVERYTHING, "All repositories you can access".into())];
    let own = if login.is_empty() {
        "Your own repositories".to_string()
    } else {
        format!("{login}  (your own)")
    };
    items.push(item(OWN, own));
    items.extend(
        organizations
            .iter()
            .map(|o| item(o, format!("{o}  (organization)"))),
    );
    items.push(item(TYPE, "Type a name (owner/name)…".into()));
    items
}

fn repo_item(r: &RepoSummary) -> PickItem {
    let mut label = r.full_name.clone();
    let marks: Vec<&str> = [
        (r.private, "private"),
        (r.fork, "fork"),
        (r.archived, "archived"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    if !marks.is_empty() {
        label.push_str(&format!("  [{}]", marks.join(", ")));
    }
    if let Some(d) = r.description.as_deref().filter(|d| !d.is_empty()) {
        label.push_str(&format!("  {d}"));
    }
    PickItem {
        value: r.full_name.clone(),
        label,
        color: None,
    }
}

impl App {
    /// True while no repository has been chosen.
    pub fn detached(&self) -> bool {
        self.gh.repo.is_empty()
    }

    fn picker(&mut self, id: u64) -> Option<&mut Picker> {
        match self
            .modals
            .iter_mut()
            .find(|m| m.id == id)
            .map(|m| &mut m.kind)
        {
            Some(ModalKind::Picker(p)) => Some(p),
            _ => None,
        }
    }

    pub fn open_switcher(&mut self) {
        let picker = Picker::new(
            "Switch repository: choose an owner",
            owner_items("", &[]),
            false,
            &[],
            |app, chosen, id| match chosen.first().map(String::as_str) {
                Some(TYPE) => app.repo_form(),
                Some(EVERYTHING) => app.list_repositories(id, Scope::Everything),
                Some(OWN) => app.list_repositories(id, Scope::Own),
                Some(org) => app.list_repositories(id, Scope::Organization(org.to_string())),
                None => {}
            },
        );
        let id = self.open(ModalKind::Picker(picker));
        // The fixed choices work at once; names are filled in when they arrive.
        self.spawn(
            |gh| Ok((gh.login()?, gh.organizations())),
            move |app, result| {
                let Some(picker) = app.picker(id) else { return };
                match result {
                    Ok((login, organizations)) => {
                        let (list, problem) = match organizations {
                            Ok(list) => (list, None),
                            Err(e) => (Vec::new(), Some(format!("Organizations: {e:#}"))),
                        };
                        let chosen = picker
                            .visible()
                            .get(picker.selected)
                            .map(|&i| picker.items[i].value.clone());
                        picker.items = owner_items(&login, &list);
                        let position = picker
                            .visible()
                            .iter()
                            .position(|&i| Some(&picker.items[i].value) == chosen.as_ref());
                        picker.selected = position.unwrap_or(0);
                        picker.error = problem;
                    }
                    Err(e) => picker.error = Some(format!("{e:#}")),
                }
            },
        );
    }

    fn list_repositories(&mut self, owners: u64, scope: Scope) {
        if let Some(p) = self.picker(owners) {
            p.busy = true;
            p.error = None;
        }
        let title = match &scope {
            Scope::Everything => "All repositories".to_string(),
            Scope::Own => "Your repositories".to_string(),
            Scope::Organization(o) => format!("Repositories of {o}"),
        };
        self.spawn(
            move |gh| gh.repositories(&scope),
            move |app, result| {
                let Some(p) = app.picker(owners) else { return };
                p.busy = false;
                match result {
                    Ok(list) if list.is_empty() => p.error = Some("No repositories there".into()),
                    Ok(list) => {
                        let items = list.iter().map(repo_item).collect();
                        let current = [app.gh.repo.clone()];
                        let title = format!("{title} ({})", list.len());
                        let picker =
                            Picker::new(title, items, false, &current, |app, chosen, id| {
                                if let Some(name) = chosen.into_iter().next() {
                                    app.switch_to(id, name);
                                }
                            });
                        app.open(ModalKind::Picker(picker));
                    }
                    Err(e) => p.error = Some(format!("{e:#}")),
                }
            },
        );
    }

    fn repo_form(&mut self) {
        let current = self.gh.repo.clone();
        let form = Form::new(
            "Switch repository",
            "Open",
            vec![Field::line("Repository", &current).hint("owner/name")],
            |app, v, id| app.switch_to(id, v[0].trim().to_string()),
        );
        self.open(ModalKind::Form(form));
    }

    /// Moves into a repository on behalf of dialog `id`, which reports failures.
    fn switch_to(&mut self, id: u64, name: String) {
        let refusal = (!self.staged.is_empty()).then_some("Commit or unstage your edits first");
        let form = !self.lock_picker(id, refusal);
        if let Some(why) = refusal {
            if form {
                self.form_error(id, why);
            }
            return;
        }
        if form {
            self.lock_form(id);
        }
        let host = self.gh.host().map(str::to_string);
        self.say(Tone::Info, format!("Opening {name}…"));
        self.spawn(
            move |_| Gh::sibling(host.as_deref(), &name),
            move |app, result| {
                if !app.modals.iter().any(|m| m.id == id) {
                    return;
                }
                match result {
                    Ok((gh, repo)) => {
                        let statistics = app.statistics_open();
                        app.reset(gh, repo);
                        if statistics {
                            app.open_stats();
                        }
                    }
                    Err(e) => {
                        let text = format!("{e:#}");
                        match app.picker(id) {
                            Some(p) => {
                                p.busy = false;
                                p.error = Some(text);
                            }
                            None => {
                                app.form_error(id, &text);
                            }
                        }
                    }
                }
            },
        );
    }

    /// Marks picker `id` busy, or shows why not. False if `id` is not a picker.
    fn lock_picker(&mut self, id: u64, refusal: Option<&str>) -> bool {
        let Some(p) = self.picker(id) else {
            return false;
        };
        p.busy = refusal.is_none();
        p.error = refusal.map(str::to_string);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    #[test]
    fn switcher_opens_from_both_screens_and_offers_typing() {
        for statistics in [false, true] {
            let mut app = crate::tests::app();
            if statistics {
                press(&mut app, KeyCode::Char('S'));
            }
            press(&mut app, KeyCode::Char('R'));
            assert!(matches!(
                app.modals.last().unwrap().kind,
                ModalKind::Picker(_)
            ));
            // The last choice leads to typing a name.
            press(&mut app, KeyCode::Down);
            press(&mut app, KeyCode::Down);
            press(&mut app, KeyCode::Enter);
            assert!(matches!(
                app.modals.last().unwrap().kind,
                ModalKind::Form(_)
            ));
        }
    }

    #[test]
    fn nothing_but_choosing_a_repository_works_without_one() {
        let mut app = crate::tests::app();
        app.gh = Gh::fake("gh-not-used");
        app.gh.repo.clear();
        press(&mut app, KeyCode::Char('n'));
        let Some(ModalKind::Picker(p)) = app.modals.last().map(|m| &m.kind) else {
            panic!("expected the repository picker");
        };
        assert!(p.title.starts_with("Switch repository"));
    }

    #[test]
    fn marks_repositories() {
        let r = RepoSummary {
            full_name: "o/r".into(),
            private: true,
            archived: true,
            ..Default::default()
        };
        assert_eq!(repo_item(&r).label, "o/r  [private, archived]");
    }
}
