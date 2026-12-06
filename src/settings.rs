//! User preferences for refreshing and throttling, kept in a small JSON file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Seconds between refreshes of live statistics; zero is off.
    pub live_refresh: u64,
    /// Seconds between refreshes of the run list while runs are active; zero is off.
    pub run_refresh: u64,
    /// Minutes for which statistics history is reused when the window reopens.
    pub history_minutes: u64,
    /// Most items fetched by each history query.
    pub history_items: usize,
    /// Most `gh` processes running at once.
    pub parallel: usize,
    /// Shortest time between starting two `gh` processes, in milliseconds.
    pub spacing_ms: u64,
    /// Automatic refresh stops after this many `gh` calls in an hour; zero is no limit.
    pub hourly_calls: usize,
    /// Automatic refresh stops when less than this share of GitHub's quota is left.
    pub reserve_percent: u64,
    /// On refresh, give open pull requests without a priority that of their issue.
    pub auto_label: bool,
    /// Repositories whose board labels were checked, by lower-case name; the label
    /// question is not asked again for them.
    pub label_setup: BTreeMap<String, LabelSetup>,
    /// Where the roadmap of a repository is read from, by lower-case name.
    pub roadmap: BTreeMap<String, RoadmapSource>,
}

/// A roadmap file: a path in a repository, or a local file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoadmapSource {
    /// A path in the repository, or a local file (`/…`, `./…`, `~/…`).
    pub path: String,
    /// `owner/name` that holds the file and the issues; empty is the open one.
    pub repo: String,
    /// Branch or tag; empty is the default branch.
    #[serde(rename = "ref")]
    pub git_ref: String,
}

/// How the label question for a repository was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelSetup {
    /// The labels were there or have been created.
    Done,
    /// The user chose not to create them.
    Declined,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            live_refresh: 30,
            run_refresh: 15,
            history_minutes: 15,
            history_items: 1500,
            parallel: 4,
            spacing_ms: 100,
            hourly_calls: 1000,
            reserve_percent: 20,
            auto_label: false,
            label_setup: BTreeMap::new(),
            roadmap: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Keeps hand-edited values from stalling or flooding the program.
    pub fn sanitized(mut self) -> Self {
        let at_least = |v: u64, min: u64| if v == 0 { 0 } else { v.max(min) };
        self.live_refresh = at_least(self.live_refresh, 10);
        self.run_refresh = at_least(self.run_refresh, 5);
        self.history_items = self.history_items.clamp(100, 10_000);
        self.parallel = self.parallel.clamp(1, 16);
        self.spacing_ms = self.spacing_ms.min(10_000);
        self.reserve_percent = self.reserve_percent.min(90);
        self
    }

    /// A missing file gives the defaults; a broken one is reported.
    pub fn load(path: &Path) -> Result<Settings> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str::<Settings>(&text)
                .map(Settings::sanitized)
                .with_context(|| format!("could not read {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("could not write {}", path.display()))
    }
}

/// `ISSUES_BOARD_CONFIG`, or the platform's usual place for settings.
pub fn default_path() -> Option<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = var("ISSUES_BOARD_CONFIG") {
        return Some(path);
    }
    let dir = if cfg!(windows) {
        var("APPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))?
    };
    Some(dir.join("issues-board").join("config.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_and_extreme_files_are_usable() {
        let s: Settings = serde_json::from_str(r#"{"live_refresh": 1, "parallel": 0}"#).unwrap();
        let s = s.sanitized();
        assert_eq!((s.live_refresh, s.parallel, s.run_refresh), (10, 1, 15));
    }

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("issues-board-test-{}", std::process::id()));
        let path = dir.join("config.json");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        let wanted = Settings {
            live_refresh: 0,
            spacing_ms: 500,
            label_setup: [("octo/demo".to_string(), LabelSetup::Declined)].into(),
            roadmap: [(
                "octo/demo".to_string(),
                RoadmapSource {
                    path: "docs/roadmap.toml".into(),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        };
        wanted.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), wanted);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
