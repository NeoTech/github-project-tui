//! Finds the user's own GitHub CLI.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

const OVERRIDE: &str = "ISSUES_BOARD_GH";
const NAME: &str = if cfg!(windows) { "gh.exe" } else { "gh" };

/// Places installers use that are not always on `PATH`, for instance when the
/// program is started from a desktop launcher.
fn usual_directories() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut dirs = Vec::new();
    if cfg!(windows) {
        dirs.extend(var("ProgramFiles").map(|p| p.join("GitHub CLI")));
        dirs.extend(var("LOCALAPPDATA").map(|p| p.join("Programs").join("GitHub CLI")));
        dirs.extend(var("LOCALAPPDATA").map(|p| p.join("Microsoft").join("WinGet").join("Links")));
        dirs.extend(var("USERPROFILE").map(|p| p.join("scoop").join("shims")));
    } else {
        dirs.extend(var("HOME").map(|p| p.join(".local").join("bin")));
        dirs.extend(
            [
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/home/linuxbrew/.linuxbrew/bin",
                "/usr/bin",
                "/snap/bin",
            ]
            .map(PathBuf::from),
        );
    }
    dirs
}

fn runnable(path: &std::path::Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 == 0 {
        return false;
    }
    meta.is_file()
}

/// Looks through `path`, then the usual directories. Relative entries are skipped
/// so that a repository cannot supply its own `gh`.
fn search(path: Option<&OsStr>, fallback: Vec<PathBuf>) -> Option<PathBuf> {
    path.map(|p| std::env::split_paths(p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(fallback)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(NAME))
        .find(|candidate| runnable(candidate))
}

/// The `gh` to run: `ISSUES_BOARD_GH` if set, otherwise the installed one.
pub fn find() -> Option<OsString> {
    std::env::var_os(OVERRIDE).or_else(|| {
        search(std::env::var_os("PATH").as_deref(), usual_directories()).map(Into::into)
    })
}

/// What to tell someone who has no `gh`.
pub fn install_help() -> String {
    let how = if cfg!(windows) {
        "  winget install --id GitHub.cli"
    } else if cfg!(target_os = "macos") {
        "  brew install gh"
    } else {
        "  https://github.com/cli/cli/blob/trunk/docs/install_linux.md"
    };
    format!(
        "The GitHub CLI `gh` was not found. issues-board uses your own installation of it.\n\
         Install it:\n{how}\n  (all systems: https://cli.github.com)\n\
         then sign in with: gh auth login\n\
         If it is installed somewhere unusual, set {OVERRIDE} to its full path."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_absolute_directories_only() {
        let exe = std::env::current_exe().unwrap();
        let dir = std::env::temp_dir().join(format!("issues-board-locate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(&exe, dir.join(NAME)).unwrap();
        let on_path = std::env::join_paths([&dir]).unwrap();
        assert_eq!(search(Some(&on_path), Vec::new()), Some(dir.join(NAME)));
        assert_eq!(search(None, vec![dir.clone()]), Some(dir.join(NAME)));
        assert_eq!(search(Some(OsStr::new(".")), vec!["relative".into()]), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
