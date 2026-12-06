//! The settings dialog and the rules that hold back automatic refreshing.

use std::time::{Duration, Instant};

use crate::gh::{Quota, throttle::LIMITER};
use crate::modal::{Field, FieldKind, Form, ModalKind};
use crate::settings::Settings;

use super::{App, Tone};

/// How often the remaining quota is asked for. The request itself is free.
const QUOTA_EVERY: Duration = Duration::from_secs(60);
/// Pause after GitHub says a rate limit was hit.
const BACK_OFF: Duration = Duration::from_secs(300);

pub const LIVE_CHOICES: &[u64] = &[0, 15, 30, 60, 120, 300, 900];

type Choices = &'static [(u64, &'static str)];

const LIVE: Choices = &[
    (0, "off"),
    (15, "15 s"),
    (30, "30 s"),
    (60, "1 min"),
    (120, "2 min"),
    (300, "5 min"),
    (900, "15 min"),
];
const RUNS: Choices = &[
    (0, "off"),
    (10, "10 s"),
    (15, "15 s"),
    (30, "30 s"),
    (60, "1 min"),
];
const HISTORY: Choices = &[
    (0, "never"),
    (5, "5 min"),
    (15, "15 min"),
    (60, "1 hour"),
    (240, "4 hours"),
];
const ITEMS: Choices = &[(300, "300"), (500, "500"), (1500, "1500"), (3000, "3000")];
const PARALLEL: Choices = &[(1, "1"), (2, "2"), (4, "4"), (8, "8")];
const SPACING: Choices = &[
    (0, "none"),
    (100, "100 ms"),
    (250, "250 ms"),
    (500, "500 ms"),
    (1000, "1 s"),
];
const HOURLY: Choices = &[
    (250, "250"),
    (500, "500"),
    (1000, "1000"),
    (2500, "2500"),
    (0, "no limit"),
];
const RESERVE: Choices = &[
    (0, "off"),
    (10, "10 %"),
    (20, "20 %"),
    (35, "35 %"),
    (50, "50 %"),
];

fn text_of(choices: Choices, value: u64) -> String {
    match choices.iter().find(|c| c.0 == value) {
        Some(c) => c.1.to_string(),
        // A value written into the file by hand.
        None => value.to_string(),
    }
}

fn value_of(choices: Choices, text: &str) -> Option<u64> {
    choices
        .iter()
        .find(|c| c.1 == text)
        .map(|c| c.0)
        .or_else(|| text.parse().ok())
}

fn field(label: &str, choices: Choices, value: u64, hint: &str) -> Field {
    let current = text_of(choices, value);
    let mut options: Vec<&str> = choices.iter().map(|c| c.1).collect();
    if !options.contains(&current.as_str()) {
        options.push(&current);
    }
    Field::choice(label, &options, &current).hint(hint)
}

const RESERVE_LABEL: &str = "Keep this share of GitHub quota";

/// Why no more automatic calls may be made this hour, if that is so.
pub fn over_budget(budget: usize) -> Option<String> {
    (budget > 0 && LIMITER.calls_last_hour() >= budget)
        .then(|| format!("hourly budget of {budget} gh calls used up"))
}

fn describe(quota: Option<&Quota>) -> String {
    let calls = LIMITER.calls_last_hour();
    match quota {
        Some(q) => format!(
            "{calls} gh calls this hour · GitHub quota left: REST {}/{}, GraphQL {}/{}",
            q.core.0, q.core.1, q.graphql.0, q.graphql.1
        ),
        None => format!("{calls} gh calls this hour · GitHub quota not read yet"),
    }
}

impl App {
    /// Puts the settings into effect.
    pub fn apply_settings(&mut self, settings: Settings) {
        LIMITER.configure(
            settings.parallel,
            Duration::from_millis(settings.spacing_ms),
        );
        self.settings = settings;
    }

    pub fn save_settings(&mut self) {
        let Some(path) = &self.config_path else {
            return;
        };
        if let Err(e) = self.settings.save(path) {
            self.say(Tone::Bad, format!("Settings not saved: {e:#}"));
        }
    }

    pub fn settings_form(&mut self) {
        let s = &self.settings;
        let place = match &self.config_path {
            Some(p) => format!("saved to {}", p.display()),
            None => "not saved: no settings folder".into(),
        };
        let mut fields = vec![
            field(
                "Live statistics refresh",
                LIVE,
                s.live_refresh,
                "while Overview or Now shows",
            ),
            field(
                "Action runs refresh",
                RUNS,
                s.run_refresh,
                "while runs are active",
            ),
            field(
                "Reuse statistics history for",
                HISTORY,
                s.history_minutes,
                "r always reloads",
            ),
            field(
                "History items per query",
                ITEMS,
                s.history_items as u64,
                "fewer is cheaper",
            ),
            field("Parallel gh calls", PARALLEL, s.parallel as u64, "throttle"),
            field("Gap between gh calls", SPACING, s.spacing_ms, "throttle"),
            field(
                "Hourly call budget for auto refresh",
                HOURLY,
                s.hourly_calls as u64,
                "your own actions are never blocked",
            ),
            field(
                RESERVE_LABEL,
                RESERVE,
                s.reserve_percent,
                &describe(self.quota.as_ref()),
            ),
        ];
        fields.extend(self.roadmap_fields());
        fields.push(
            Field::toggle("Label pull requests from their issues", s.auto_label)
                .hint("on refresh, writes to GitHub: adds a missing priority"),
        );
        let form = Form::new(
            format!("Settings · {place}"),
            "Save",
            fields,
            |app, v, id| {
                let n = |choices, i: usize| value_of(choices, &v[i]);
                let old = app.settings.clone();
                let roadmap = match app.read_roadmap_fields(&v[8..11]) {
                    Ok(r) => r,
                    Err(e) => {
                        app.form_error(id, &e);
                        return;
                    }
                };
                let settings = Settings {
                    live_refresh: n(LIVE, 0).unwrap_or(old.live_refresh),
                    run_refresh: n(RUNS, 1).unwrap_or(old.run_refresh),
                    history_minutes: n(HISTORY, 2).unwrap_or(old.history_minutes),
                    history_items: n(ITEMS, 3).map_or(old.history_items, |x| x as usize),
                    parallel: n(PARALLEL, 4).map_or(old.parallel, |x| x as usize),
                    spacing_ms: n(SPACING, 5).unwrap_or(old.spacing_ms),
                    hourly_calls: n(HOURLY, 6).map_or(old.hourly_calls, |x| x as usize),
                    reserve_percent: n(RESERVE, 7).unwrap_or(old.reserve_percent),
                    auto_label: v[11] == "true",
                    label_setup: old.label_setup.clone(),
                    roadmap,
                };
                let roadmap_moved = settings.roadmap != old.roadmap;
                if settings.auto_label && !old.auto_label {
                    // Turning it on again is a way to retry what failed.
                    app.label_failures.clear();
                }
                app.close(id);
                app.apply_settings(settings.sanitized());
                app.say(Tone::Good, "Settings applied");
                app.save_settings();
                if roadmap_moved {
                    app.roadmap_moved();
                }
            },
        );
        let id = self.open(ModalKind::Form(form));
        self.read_quota(Some(id));
    }

    /// Asks GitHub how much quota is left, and shows it in the dialog if open.
    pub fn read_quota(&mut self, dialog: Option<u64>) {
        self.quota_asked = Some(Instant::now());
        self.spawn(
            |gh| gh.quota(),
            move |app, result| {
                // GitHub Enterprise may have rate limiting switched off.
                let Ok(quota) = result else { return };
                let text = describe(Some(&quota));
                app.quota = Some(quota);
                let form = app.modals.iter_mut().find(|m| Some(m.id) == dialog);
                if let Some(ModalKind::Form(f)) = form.map(|m| &mut m.kind)
                    && let Some(field) = f.fields.iter_mut().find(|f| f.label == RESERVE_LABEL)
                    && matches!(field.kind, FieldKind::Choice(..))
                {
                    field.hint = text;
                }
            },
        );
    }

    /// Keeps the quota figure current while something refreshes by itself.
    pub fn watch_quota(&mut self) {
        let due = self.quota_asked.is_none_or(|t| t.elapsed() >= QUOTA_EVERY);
        if due && self.settings.reserve_percent > 0 {
            self.read_quota(None);
        }
    }

    pub fn note_failure(&mut self, error: &str) {
        if error.to_lowercase().contains("rate limit") {
            self.backed_off = Some(Instant::now() + BACK_OFF);
        }
    }

    /// Why automatic refreshing is on hold, if it is.
    pub fn auto_paused(&self) -> Option<String> {
        if self.backed_off.is_some_and(|until| Instant::now() < until) {
            return Some("GitHub reported a rate limit; waiting 5 minutes".into());
        }
        if let Some(why) = over_budget(self.settings.hourly_calls) {
            return Some(why);
        }
        let reserve = self.settings.reserve_percent;
        self.quota.as_ref().and_then(|q| quota_low(q, reserve))
    }
}

/// Why less of GitHub's quota is left than the `reserve` share, if that is so.
pub fn quota_low(quota: &Quota, reserve: u64) -> Option<String> {
    let low = |(left, limit): (u64, u64)| limit > 0 && left * 100 < limit * reserve;
    (low(quota.core) || low(quota.graphql))
        .then(|| format!("less than {reserve}% of GitHub's quota is left"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        app.handle(Event::Key(KeyEvent::new(code, modifiers)));
    }

    #[test]
    fn dialog_changes_settings_from_either_screen() {
        for screen in [None, Some('S')] {
            let mut app = crate::tests::app();
            if let Some(key) = screen {
                press(&mut app, KeyCode::Char(key), KeyModifiers::NONE);
            }
            let before = app.modals.len();
            press(&mut app, KeyCode::Char(','), KeyModifiers::NONE);
            assert_eq!(app.modals.len(), before + 1);
            // The first field is the live refresh: step it from 30 s to 1 min.
            press(&mut app, KeyCode::Right, KeyModifiers::NONE);
            press(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
            assert_eq!(app.settings.live_refresh, 60);
            assert_eq!(app.modals.len(), before);
        }
    }

    #[test]
    fn auto_labelling_is_off_until_switched_on() {
        let mut app = crate::tests::app();
        assert!(!app.settings.auto_label);
        app.label_failures.insert((1, "P1".into()));
        press(&mut app, KeyCode::Char(','), KeyModifiers::NONE);
        // The last field, reached by going up past the Save button.
        press(&mut app, KeyCode::Up, KeyModifiers::NONE);
        press(&mut app, KeyCode::Up, KeyModifiers::NONE);
        press(&mut app, KeyCode::Char(' '), KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(app.settings.auto_label);
        assert!(app.label_failures.is_empty());
    }

    #[test]
    fn low_quota_and_rate_limits_pause_automatic_refresh() {
        let mut app = crate::tests::app();
        app.settings.hourly_calls = 0;
        assert_eq!(app.auto_paused(), None);
        app.quota = Some(Quota {
            core: (5000, 5000),
            graphql: (100, 5000),
        });
        assert!(app.auto_paused().unwrap().contains("quota"));
        app.quota = None;
        app.note_failure("HTTP 403: API rate limit exceeded");
        assert!(app.auto_paused().unwrap().contains("rate limit"));
    }
}
