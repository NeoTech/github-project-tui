# github-project-tui

**issues-board** is a terminal board for GitHub issues, pull requests and Actions, written
in Rust with [ratatui](https://ratatui.rs). It runs the
[GitHub CLI](https://cli.github.com) in the background, so it uses your existing `gh`
login and stores no tokens. It is built for Linux, macOS and Windows.

- Manage issues, pull requests and labels
- Inspect, cancel, restart and start Actions runs
- Edit files and workflows and commit them as a pull request
- A statistics screen with live pull request status, a board, velocity and insights

<img src="screenshot.png">

## Requirements

- Your own [GitHub CLI](https://cli.github.com), signed in with `gh auth login`.
  issues-board finds it on your `PATH` or in the usual install locations; set
  `ISSUES_BOARD_GH` to its full path if it lives elsewhere.
- `curl` for installing and updating (included in macOS, Windows 10+ and most Linux systems)

## Install

Linux and macOS, into `~/.local/bin` (or `~/bin` / `~/.cargo/bin` if that is what is
on your `PATH`):

```sh
curl -fsSL https://raw.githubusercontent.com/NeoTech/github-project-tui/main/install.sh | sh
```

Windows (PowerShell), into `%USERPROFILE%\.local\bin`, which is added to your user `PATH`:

```powershell
irm https://raw.githubusercontent.com/NeoTech/github-project-tui/main/install.ps1 | iex
```

`ISSUES_BOARD_VERSION` picks a release and `ISSUES_BOARD_INSTALL_DIR` another directory.
The download is checked against the release's `SHA256SUMS`. You can also download an
archive from the [Releases page](https://github.com/NeoTech/github-project-tui/releases),
or build from a clone with a recent stable Rust: `cargo install --path .`.

## Update

```sh
issues-board self-update --check   # is there a newer release?
issues-board self-update           # download it and replace this program
```

## Run

```sh
issues-board                 # repository of the current directory, or pick one
issues-board owner/name      # any repository
issues-board --no-mouse      # leave text selection to the terminal
```

Inside the program `R` switches repository: choose all repositories, your own or one
of your organizations, then the repository (type to search), or enter `owner/name`.

## Layout

There are two screens, named in the top bar: the **Workspace** (below) and
**Statistics**. `S` or a click on the name switches between them.

The Workspace has three panes: **navigation** (left), **list** (middle) and **reading** (right). The bottom
line shows the keys that apply to the current selection. `a` opens them as a menu and `?`
shows help. Narrow terminals show two panes.

| Keys | Action |
| --- | --- |
| `Tab`, `←` `→`, `h` `l` | change pane |
| `↑` `↓`, `j` `k`, `PgUp`, `PgDn`, `g`, `G` | move or scroll |
| `1`–`6` | Issues, Pull Requests, Action Runs, Workflows, Files, Labels |
| `/` | filter the list |
| `S` | open the statistics window |
| `r` / `R` / `q` | refresh / switch repository / quit |

## Features

| Section | What you can do |
| --- | --- |
| Issues | create `n`, edit `e`, comment `c`, labels `L`, assignees `A`, close/reopen `x`, delete `D` |
| Pull requests | the above, plus diff `d`, review `v`, merge `m`, draft/ready `t`, close and delete branch `D` |
| Action runs | jobs and logs `v`, cancel `s`, restart `x`, restart failed `X`, debug restart `b`, delete `D` |
| Workflows | start with inputs `t`, view runs `v`, edit `e`, new `n`, enable/disable `E` |
| Files | browse any branch `b`, edit `e`, new `n`, delete `D`, commit and open a PR `C` |
| Labels | create `n`, edit `e`, delete `D` |

Issues, pull requests, runs and workflows are loaded 100 at a time. Moving past the end
of a list loads the next 100 (`M` does the same), until GitHub has no more. `r` reads
the loaded pages again; changing the state filter or repository starts over. The `/`
filter searches what has been loaded.

## Statistics

`S` opens a full-screen window with eight pages: **Overview** (live and headline
figures with written insights), **Now** (running and recently failed Actions, reviews
waiting for you, incoming reviews, and pull requests grouped as ready to merge,
approved, needing review, changes requested, failing, conflicting or draft), **Board**, **Priorities**, **Velocity**, **People** (who closed,
merged and reviewed), **Labels** and **Community**. `Tab` or `1`–`8` changes page and
`Esc` returns to the main screen. `r` refreshes now; `i` cycles the automatic refresh
rate. Only the live data is polled, while Overview or Now is
showing; history is fetched again when you press `r`. `s` sorts by priority, age,
last update or label.

Filters apply to every page: authors `f` (everyone, team, contributors, external, bots),
period `w` (7, 30 or 90 days), person `p`, label `t`; `x` clears them. On the board,
arrows move between cards, `Enter` opens one and `o` shows it in the browser.

How items are classified:

| Board column | Rule, first match wins |
| --- | --- |
| Done | completed issue or merged PR within the period |
| Blocked | open, with a label containing `blocked` or `on hold` |
| In review | PR ready for review, or issue with such a PR that will close it |
| In progress | draft PR, or issue that is assigned or has a draft PR |
| Backlog | issue with a priority label |
| Triage | everything else that is open |

Priorities are read from labels such as `P1`, `priority: p2`, `prio/P3` or `priority-1` (P0–P8).
*Team* means owners, members and collaborators; *contributors* have landed commits;
*external* is everyone else. The data comes from read-only `gh api graphql` queries,
at most 1500 items per query; the page says so when that makes figures incomplete.

GitHub does not allow pull requests to be deleted; `D` closes one and removes its branch.

## Settings and throttling

`,` opens the settings from either screen. They are saved to
`~/.config/issues-board/config.json` (Linux), `~/Library/Application Support/issues-board/`
(macOS) or `%APPDATA%\issues-board\` (Windows); `ISSUES_BOARD_CONFIG` overrides the path.

| Setting | Default |
| --- | --- |
| Live statistics refresh | 30 s |
| Action runs refresh, while runs are active | 15 s |
| Reuse statistics history when reopening | 15 min |
| History items per query | 1500 |
| Parallel `gh` calls | 4 |
| Gap between `gh` calls | 100 ms |
| Hourly call budget for automatic refresh | 1000 |
| Share of GitHub quota to keep in reserve | 20 % |
| Label pull requests from their issues | off |

When the budget or the reserve is reached, or GitHub reports a rate limit, automatic
refreshing pauses and says why. Things you ask for yourself still run. One `gh` call
can use several API requests, which is why the quota reserve is checked as well.

### Labelling pull requests from their issues

This setting writes to GitHub, so it is off until you turn it on. Then each `r` in
the Workspace (any section) also checks the open pull requests, up to the 500 most
recently updated, whatever the list shows. A pull request without a priority label
gets the priority label of the issues it links to: GitHub's closing references, and
`Fixes #N`, `Closes #N`, `Resolves #N` or `Refs #N` in its description. With several
linked issues the highest priority (lowest number) wins. A pull request that already
has a priority, or links to no issue with one, is left unchanged, and labels are
only ever added.

The check counts as automatic: it is skipped while the hourly budget, the quota
reserve or a rate limit holds automatic refreshing back. The status line lists what
was labelled. A label that cannot be added is shown and not tried again until the
setting is turned off and on.

## Editing files

Saving in the editor (`Ctrl+S`) *stages* the change in memory. Stage as many files as you
like, then press `C` (or `Ctrl+O` in the editor) to create a branch with a single commit
and open a pull request. Your local checkout is never touched. The commit is refused if a
file changed on the base branch after you opened it. Line endings and file modes are kept.

Staged edits live only while the program runs.

## How `gh` is used

Native subcommands (`gh issue`, `gh pr`, `gh label`, `gh run`, `gh workflow`) are used
where they fit. `gh api` is used for editing titles, bodies, assignees and labels (some `gh` releases
fail on `edit` because of GitHub's retired classic projects, and `gh label` does not
escape names such as `kind/bug`), and for browsing files and committing without a
local clone.

Set `ISSUES_BOARD_GH` to use a different `gh` executable.

## Development

```sh
cargo test
cargo clippy --all-targets
```

## Releases

Pushing a version tag builds and publishes a release (`.github/workflows/release.yml`):

```sh
# the tag must match `version` in Cargo.toml
git tag v0.2.1
git push origin v0.2.1
```

| Archive | For |
| --- | --- |
| `x86_64-unknown-linux-gnu` | Linux x86-64 with glibc 2.35 or newer |
| `x86_64-unknown-linux-musl` | any Linux x86-64, statically linked |
| `aarch64-unknown-linux-gnu` | Linux ARM64 with glibc 2.35 or newer |
| `aarch64-unknown-linux-musl` | any Linux ARM64, statically linked |
| `x86_64-pc-windows-msvc` | Windows x86-64 |
| `universal-apple-darwin` | macOS 11 or newer, Intel and Apple silicon |

Each release includes `SHA256SUMS`. A tag with a suffix (`v0.2.0-rc.1`, with the same
version in Cargo.toml) is marked as a prerelease. Running the workflow by hand builds
the archives as workflow artifacts without publishing.

The macOS binary is not signed or notarised. If macOS blocks a downloaded copy, run
`xattr -d com.apple.quarantine issues-board`.

## License

Copyright 2026 NeoTech. Licensed under the [Apache License, Version 2.0](LICENSE).
