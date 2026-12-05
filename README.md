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
| `1`–`7` | Issues, Pull Requests, Action Runs, Workflows, Files, Labels, Runners |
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
| Runners | self-hosted runners: online or offline, busy or idle, OS and labels; state filter `f`; a busy runner shows its job, `v` goes to its run; registration token `n`, removal token `N`; labels `L`; mark `m`, then add `+`, remove `-`, remove all custom `C`, copy labels of the runner under the cursor `T`, unmark all `U` |

The reading pane of a run shows the runner (and runner group) of each job, or the
labels a job waits for while no runner has taken it.

### Runners

The Runners section lists the repository's own self-hosted runners. GitHub-hosted
runners are not listed, and neither are runners of an organization. Listing runners
needs admin access to the repository; without it the section says why, and the
other sections work as usual. `f` shows all, online or offline runners.

GitHub does not say which job a runner is working on. For the selected busy runner
the app reads the runs in progress and their jobs (at most 20 runs, one call each,
stopping at the match). This waits, like automatic refreshing, while the hourly call
budget is used up or GitHub's rate limit is low.

`n` gets a new registration token, also when no runner is listed; `N` gets a removal
token. Each asks first, as GitHub makes a new token every time; no token is fetched
automatically or on refresh. Both need admin access to the repository. The dialog
shows the expiry time (one hour) and the command for Linux and macOS
(`./config.sh --url https://github.com/OWNER/REPO --token …`, or
`./config.sh remove --token …`) and for Windows (`config.cmd`). The URL uses the
repository's host, so it works with GitHub Enterprise. The token stays hidden until
`s` shows it. `t` copies the token, `c` the command and `w` the Windows command,
through the terminal (OSC 52); in tmux this needs `set -g set-clipboard on`. Where
the terminal does not allow it, start with `--no-mouse` and select the text after `s`.
The token is not saved or logged, and is forgotten when the dialog closes or the
repository changes. Tokens for organization runners are not offered.

#### Runner labels

Each runner label is either set by GitHub (read-only, such as `self-hosted`, `Linux`,
`X64`) or custom. Only custom labels can be changed; the read-only ones are shown but
never offered for removal. Runner labels are not issue labels: the Labels section is
not involved.

| Keys | Action |
| --- | --- |
| `L` | labels of the runner under the cursor: the custom labels that the loaded runners use, with this runner's checked. `Space` toggles, typing a name and `Enter` adds a new one, `Enter` applies |
| `m` | mark or unmark the runner under the cursor (`✚` in the list) and move down |
| `+` / `-` | add labels to / remove labels from all marked runners |
| `C` | remove all custom labels from the marked runners |
| `T` | copy the custom labels of the runner under the cursor to the marked runners: **add** keeps their other labels, **replace** removes their other custom labels |
| `U` | unmark all runners |

`L` reads the runner's labels first and then sends only what you changed, so a label
someone else added meanwhile stays. A change of several runners, and any change that
removes a label, first shows each runner with the labels to add and remove and is
written only after `y`. A long list scrolls (`↓`, `PgDn`); `y` works only once its end
has been shown. A change applies to the marked runners the list shows: marks hidden by
the state filter or `/` are left out, and the list title counts them (`+1 hidden`).
Workflows choose runners by label (`runs-on`): a job that asks
for a removed label waits in the queue until a runner with that label is online.

Runners are written one at a time, and new labels are added before old ones are
removed. The result of each runner is shown; a failed write is not repeated. A refusal
(no admin access) or a rate limit stops the remaining runners, and after a refusal the
labels stay read-only until you switch repository. A change is not
started if it would go past the hourly call budget. The runners are read again
afterwards. Runners of an organization are not supported. Saved templates are not
available: copy from a runner instead.

Issues, pull requests, runs, workflows and runners are loaded 100 at a time. Moving past the end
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
| Triage | everything else that is open, including paused (`P?`) issues |

Priorities are read from labels such as `P1`, `priority: p2`, `prio/P3` or `priority-1` (P0–P9).
`P?` (also `priority: p?`) marks an item as paused: it has no real priority, so it stays
in Triage, and the statistics list it after P9.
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
only ever added. A paused `P?` counts as a priority: a pull request that has one gets
no other, and it is copied from an issue only when no linked issue has a real priority.

The check counts as automatic: it is skipped while the hourly budget, the quota
reserve or a rate limit holds automatic refreshing back. The status line lists what
was labelled. A label that cannot be added is shown and not tried again until the
setting is turned off and on.

## Board labels

The first time you open a repository, its labels are read and compared with this
template. If some are missing and your account may create labels, you are asked
once, with the list of labels that would be created. `y` creates them, `n` declines,
`Esc` asks again next time. The answer is kept per repository in the settings file
(`label_setup`); delete the repository's entry there to be asked again.

| Label | Colour | Description |
| --- | --- | --- |
| `P1` | `#B60205` | Unsafe or wrong output, crash or data loss. Defects only; fix first |
| `P2` | `#D93F0B` | Main is broken, or a regression in the last release with no workaround. Defects only |
| `P3` | `#E99695` | Wrong behaviour that a user hits, with a workaround. Defects only |
| `P4` | `#F9A03F` | Work the maintainer asked for, for the next release. Quote the request in the issue |
| `P5` | `#FBCA04` | Tooling and agent support: keep up with what shipped, unblock contributors |
| `P6` | `#C2E0C6` | Accepted enhancement, not scheduled |
| `P7` | `#BFD4F2` | Owed polish and small fixes: wording, layout, a missing test. Default for follow-ups |
| `P8` | `#C5DEF5` | Larger idea that needs design or research before code |
| `P9` | `#D4D4D4` | Someday: not picked while other work is free |
| `P?` | `#D4C5F9` | Paused: not picked until the maintainer sets a real priority |
| `blocked` | `#B60205` | Waiting on another issue or a decision |

`P1` to `P3` are for defects only, and an item has one priority label. `P0` is read
but not created.

Only missing labels are created; existing ones are never edited, renamed, recoloured
or deleted, and names are compared without regard to case. A priority counts as
present in any format the board reads, and `blocked` as present when a label contains
`blocked` or `on hold`. A repository that already has priority labels in its own format
(such as `priority: p1`) gets no `P1`–`P9` or `P?` next to them. The labels are read
again just before writing, and the first label that cannot be created stops the setup;
the question then comes back the next time the repository is opened. Without
permission to create labels the status line says so and the board stays read-only.
The check is skipped while automatic refreshing is held back, and a repository that
has been settled is not read again.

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
escape names such as `kind/bug`), for browsing files and committing without a
local clone, and for runners and runner tokens (`POST actions/runners/registration-token`
and `remove-token`, only after you confirm).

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
