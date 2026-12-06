//! A terminal board for GitHub issues, pull requests and Actions, built on `gh`.

mod app;
mod gh;
mod modal;
mod render;
mod roadmap;
mod settings;
mod stats;
mod ui;
mod update;
mod workflow;

use std::io::stdout;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;

use app::{App, Section};

const USAGE: &str = "issues-board: GitHub issues, pull requests and Actions in the terminal

Usage: issues-board [OPTIONS] [OWNER/REPO]
       issues-board self-update [--check] [--force]

Without OWNER/REPO the repository of the current directory is used; outside a
repository you are asked to pick one.

Options:
  -R, --repo <OWNER/REPO>  repository to open
      --no-mouse           leave the mouse to the terminal (for text selection)
  -h, --help               show this help
  -V, --version            show the version

Requires the GitHub CLI (https://cli.github.com), signed in with `gh auth login`.
Press ? inside the program for the keys.";

struct Options {
    repo: Option<String>,
    mouse: bool,
}

fn options(args: impl Iterator<Item = String>) -> Result<Option<Options>> {
    let mut o = Options {
        repo: None,
        mouse: true,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("issues-board {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--no-mouse" => o.mouse = false,
            "-R" | "--repo" => match args.next() {
                Some(r) => o.repo = Some(r),
                None => bail!("{arg} needs a value"),
            },
            other if other.starts_with('-') => bail!("unknown option {other}; see --help"),
            other => o.repo = Some(other.to_string()),
        }
    }
    Ok(Some(o))
}

fn leave_modes() {
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let started = Instant::now();
    let mut frame = 0;
    let mut redraw = true;
    if app.detached() {
        app.open_switcher();
    } else {
        app.load(Section::Issues);
        app.check_labels();
    }
    while !app.quit {
        redraw |= app.receive();
        redraw |= app.tick();
        let spin = (started.elapsed().as_millis() / 120) as usize;
        if app.busy > 0 && spin != frame {
            frame = spin;
            redraw = true;
        }
        if redraw {
            terminal.draw(|f| ui::draw(f, app, frame))?;
            redraw = false;
        }
        if event::poll(Duration::from_millis(50))? {
            // Drain the queue so that held keys do not lag behind the screen. Windows
            // has no bracketed paste, so wait a moment there to collect a whole one.
            let quiet = Duration::from_millis(if cfg!(windows) { 15 } else { 0 });
            let mut events = vec![event::read()?];
            while events.len() < 100_000 && event::poll(quiet)? {
                events.push(event::read()?);
            }
            if cfg!(windows) {
                events = app::input::join_pastes(events);
            }
            for event in events {
                app.handle(event);
                // A copy to the clipboard goes to the terminal as an OSC 52 sequence.
                app.flush_clipboard(&mut stdout())?;
                redraw = true;
                if app.quit {
                    break;
                }
                // Keys depend on state that tick keeps current.
                app.tick();
            }
        }
    }
    Ok(())
}

/// Opens the wanted repository. Run outside any repository, the program starts
/// without one so that it can be picked from a list.
fn connect(wanted: Option<&str>) -> Result<(gh::Gh, gh::RepoInfo)> {
    gh::require()?;
    gh::Gh::connect(wanted).or_else(|e| {
        let detached = gh::Gh::detached();
        match detached.login() {
            Ok(_) if wanted.is_none() => Ok((
                detached,
                gh::RepoInfo {
                    default_branch: "main".into(),
                },
            )),
            Ok(_) => Err(e.context("could not open that repository")),
            Err(_) => {
                Err(e.context("could not reach GitHub; are you signed in? Run: gh auth login"))
            }
        }
    })
}

fn start() -> Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.next_if(|a| a == "self-update").is_some() {
        return update::command(args);
    }
    let Some(options) = options(args)? else {
        return Ok(());
    };
    eprintln!("Connecting to GitHub…");
    let (gh, repo) = connect(options.repo.as_deref())?;
    let mut app = App::new(gh, repo);
    app.config_path = settings::default_path();
    let loaded = match &app.config_path {
        Some(path) => settings::Settings::load(path),
        None => Ok(Default::default()),
    };
    match loaded {
        Ok(s) => app.apply_settings(s),
        Err(e) => {
            app.apply_settings(Default::default());
            // Never overwrite a file the user may want to repair.
            app.config_path = None;
            app.error("Settings ignored", format!("{e:#}"));
        }
    }

    let mut terminal = ratatui::try_init()?;
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        leave_modes();
        previous(info);
    }));
    // Not every terminal supports these; the program works without them.
    let _ = execute!(stdout(), EnableBracketedPaste);
    if options.mouse {
        let _ = execute!(stdout(), EnableMouseCapture);
    }
    let result = run(&mut terminal, &mut app);
    leave_modes();
    ratatui::restore();
    result
}

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("issues-board: {e:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
