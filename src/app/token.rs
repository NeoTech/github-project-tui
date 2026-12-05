//! Runner tokens in the Runners section: `n` gets a registration token and `N` a
//! removal token, each after a confirmation. The token lives only in its dialog
//! (and, for a moment, on its way to the clipboard); it is hidden until asked for.

use std::io::{self, Write};

use anyhow::Result;
use base64::Engine;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::gh::token::{RunnerToken, Secret, TokenKind};
use crate::modal::ModalKind;

use super::commands::Cmd;
use super::{App, Tone};

/// Shown in place of a hidden token.
pub const MASK: &str = "••••••••";

pub struct TokenDialog {
    pub kind: TokenKind,
    pub token: RunnerToken,
    /// The repository's address, for `config.sh --url`.
    pub url: String,
    /// Whether the token is shown instead of `MASK`.
    pub shown: bool,
}

impl TokenDialog {
    /// The command that uses the token, with `token` in its place.
    pub fn command(&self, windows: bool, token: &str) -> String {
        let script = if windows {
            r".\config.cmd"
        } else {
            "./config.sh"
        };
        match self.kind {
            TokenKind::Registration => format!("{script} --url {} --token {token}", self.url),
            TokenKind::Removal => format!("{script} remove --token {token}"),
        }
    }

    /// The token, or `MASK` while it is hidden.
    pub fn visible_token(&self) -> &str {
        if self.shown {
            self.token.token.expose()
        } else {
            MASK
        }
    }
}

impl App {
    /// Available with or without runners in the list.
    pub(super) fn token_commands(&self, list: &mut Vec<(char, &'static str, Cmd)>) {
        list.extend([
            ('n', "Get a registration token", Cmd::New),
            ('N', "Get a removal token", Cmd::RemovalToken),
        ]);
    }

    /// Asks first: each call makes a new token on GitHub.
    pub(super) fn ask_runner_token(&mut self, kind: TokenKind) {
        let purpose = match kind {
            TokenKind::Registration => "lets a machine join it as a self-hosted runner",
            TokenKind::Removal => "lets a runner remove its registration",
        };
        let text = format!(
            "Get a new {} token for {}?\n\nGitHub creates a token that {purpose}. \
             It expires after one hour. Treat it as a password.",
            kind.name(),
            self.gh.repo
        );
        self.confirm("Runner token", text, move |app| app.get_runner_token(kind));
    }

    fn get_runner_token(&mut self, kind: TokenKind) {
        self.say(Tone::Info, format!("Getting a {} token…", kind.name()));
        self.spawn(
            move |gh| gh.runner_token(kind),
            move |app, result| app.token_received(kind, result),
        );
    }

    /// Shows the new token, or why there is none. A reply for another repository
    /// never arrives here (see `spawn`), and is dropped with its token.
    pub(super) fn token_received(&mut self, kind: TokenKind, result: Result<RunnerToken>) {
        match result {
            Ok(token) => {
                let url = self.gh.web_url();
                self.open(ModalKind::RunnerToken(Box::new(TokenDialog {
                    kind,
                    token,
                    url,
                    shown: false,
                })));
                // The reply may arrive while another dialog takes keys: then the
                // token waits underneath it, so that typed letters cannot show or
                // copy it (only the statistics window stays below, as it is drawn
                // first).
                let at = self
                    .modals
                    .iter()
                    .rposition(|m| matches!(m.kind, ModalKind::Statistics))
                    .map_or(0, |i| i + 1);
                if at + 1 < self.modals.len()
                    && let Some(dialog) = self.modals.pop()
                {
                    self.modals.insert(at, dialog);
                    self.say(
                        Tone::Good,
                        format!(
                            "Got a {} token; it shows when this dialog closes",
                            kind.name()
                        ),
                    );
                } else {
                    self.say(Tone::Good, format!("Got a {} token", kind.name()));
                }
            }
            Err(e) => {
                self.say(Tone::Bad, "No runner token");
                self.error("No runner token", format!("{e:#}"));
            }
        }
    }

    /// Handles a key in the token dialog; false closes it, which drops the token.
    pub(super) fn token_key(&mut self, d: &mut TokenDialog, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return true;
        }
        let token = d.token.token.expose();
        match key.code {
            KeyCode::Char('s') => d.shown = !d.shown,
            KeyCode::Char('t') => self.copy(Secret::new(token.to_string()), "the token"),
            KeyCode::Char('c') => self.copy(Secret::new(d.command(false, token)), "the command"),
            KeyCode::Char('w') => {
                self.copy(Secret::new(d.command(true, token)), "the Windows command")
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return false,
            _ => {}
        }
        true
    }

    fn copy(&mut self, text: Secret, what: &str) {
        self.clipboard = Some(text);
        self.say(
            Tone::Good,
            format!("Copied {what} (if the terminal allows OSC 52)"),
        );
    }

    /// Hands text waiting for the clipboard to the terminal, as an OSC 52 sequence.
    pub fn flush_clipboard(&mut self, out: &mut impl Write) -> io::Result<()> {
        let Some(text) = self.clipboard.take() else {
            return Ok(());
        };
        let encoded = Secret::new(base64::engine::general_purpose::STANDARD.encode(text.expose()));
        out.write_all(b"\x1b]52;c;")?;
        out.write_all(encoded.expose().as_bytes())?;
        out.write_all(b"\x07")?;
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Section;
    use anyhow::anyhow;
    use ratatui::crossterm::event::Event;

    const FAKE: &str = "FAKE-RUNNER-TOKEN-0000";

    fn app() -> App {
        let mut app = crate::tests::app();
        app.section = Section::Runners;
        app.panes[Section::Runners.index()].loaded = true;
        app
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn token() -> RunnerToken {
        RunnerToken {
            token: Secret::new(FAKE.into()),
            expires_at: "2026-12-05T15:04:05Z".into(),
        }
    }

    fn dialog(app: &App) -> Option<&TokenDialog> {
        app.modals.iter().find_map(|m| match &m.kind {
            ModalKind::RunnerToken(d) => Some(&**d),
            _ => None,
        })
    }

    /// Everything the app could show or keep outside the dialog.
    fn outside_text(app: &App) -> String {
        let status = app.status.as_ref().map(|s| s.0.clone()).unwrap_or_default();
        let messages: Vec<String> = app
            .modals
            .iter()
            .filter_map(|m| match &m.kind {
                ModalKind::Message { title, text, .. } => Some(format!("{title} {text}")),
                ModalKind::Confirm { title, text, .. } => Some(format!("{title} {text}")),
                _ => None,
            })
            .collect();
        format!("{status} {}", messages.join(" "))
    }

    #[test]
    fn asks_before_getting_a_token_even_without_runners() {
        let mut app = app();
        assert!(app.runners.is_empty());
        press(&mut app, KeyCode::Char('n'));
        assert!(matches!(
            app.modals.last().map(|m| &m.kind),
            Some(ModalKind::Confirm { text, .. }) if text.contains("registration token for octo/demo")
        ));
        // Nothing was asked of GitHub yet.
        assert_eq!(app.busy, 0);
        press(&mut app, KeyCode::Esc);
        assert!(app.modals.is_empty());
        assert_eq!(app.busy, 0);

        press(&mut app, KeyCode::Char('N'));
        assert!(matches!(
            app.modals.last().map(|m| &m.kind),
            Some(ModalKind::Confirm { text, .. }) if text.contains("removal token")
        ));
        // `n` in a confirmation means no.
        press(&mut app, KeyCode::Char('n'));
        assert!(app.modals.is_empty());
        assert_eq!(app.busy, 0);
    }

    #[test]
    fn the_token_is_hidden_until_asked_for() {
        let mut app = app();
        app.token_received(TokenKind::Registration, Ok(token()));
        let d = dialog(&app).unwrap();
        assert!(!d.shown);
        assert_eq!(d.visible_token(), MASK);
        assert!(!outside_text(&app).contains(FAKE));
        press(&mut app, KeyCode::Char('s'));
        assert_eq!(dialog(&app).unwrap().visible_token(), FAKE);
        press(&mut app, KeyCode::Char('s'));
        assert_eq!(dialog(&app).unwrap().visible_token(), MASK);
    }

    #[test]
    fn a_late_token_waits_under_an_open_dialog() {
        let mut app = app();
        app.confirm("Other", "Something else?", |_| {});
        app.token_received(TokenKind::Registration, Ok(token()));
        assert!(matches!(
            app.modals.last().map(|m| &m.kind),
            Some(ModalKind::Confirm { .. })
        ));
        // Letters meant for the other dialog neither show nor copy the token.
        for c in ['s', 't', 'c', 'w'] {
            press(&mut app, KeyCode::Char(c));
        }
        assert!(app.clipboard.is_none());
        assert!(!dialog(&app).unwrap().shown);
        press(&mut app, KeyCode::Esc);
        assert!(matches!(
            app.modals.last().map(|m| &m.kind),
            Some(ModalKind::RunnerToken(_))
        ));
    }

    #[test]
    fn writes_the_commands() {
        let mut app = app();
        app.token_received(TokenKind::Registration, Ok(token()));
        let d = dialog(&app).unwrap();
        assert_eq!(
            d.command(false, "T"),
            "./config.sh --url https://github.com/octo/demo --token T"
        );
        assert_eq!(
            d.command(true, "T"),
            r".\config.cmd --url https://github.com/octo/demo --token T"
        );
        let removal = TokenDialog {
            kind: TokenKind::Removal,
            token: token(),
            url: "https://ghe.example.com/octo/demo".into(),
            shown: false,
        };
        assert_eq!(removal.command(false, "T"), "./config.sh remove --token T");
        assert_eq!(removal.command(true, "T"), r".\config.cmd remove --token T");
    }

    #[test]
    fn closing_drops_the_token() {
        for key in [KeyCode::Esc, KeyCode::Enter, KeyCode::Char('q')] {
            let mut app = app();
            app.token_received(TokenKind::Registration, Ok(token()));
            press(&mut app, key);
            assert!(dialog(&app).is_none());
            assert!(app.modals.is_empty());
            assert!(app.clipboard.is_none());
        }
    }

    #[test]
    fn copies_through_the_terminal_and_not_the_status_line() {
        let mut app = app();
        app.token_received(TokenKind::Registration, Ok(token()));
        press(&mut app, KeyCode::Char('c'));
        assert!(!outside_text(&app).contains(FAKE));
        let mut out = Vec::new();
        app.flush_clipboard(&mut out).unwrap();
        let expected = base64::engine::general_purpose::STANDARD.encode(format!(
            "./config.sh --url https://github.com/octo/demo --token {FAKE}"
        ));
        assert_eq!(out, format!("\x1b]52;c;{expected}\x07").into_bytes());
        assert!(app.clipboard.is_none());

        press(&mut app, KeyCode::Char('t'));
        let mut out = Vec::new();
        app.flush_clipboard(&mut out).unwrap();
        let expected = base64::engine::general_purpose::STANDARD.encode(FAKE);
        assert_eq!(out, format!("\x1b]52;c;{expected}\x07").into_bytes());
        // Nothing waits: a second flush writes nothing.
        let mut out = Vec::new();
        app.flush_clipboard(&mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn explains_no_access() {
        let mut app = app();
        let refused = crate::gh::token::explain_refusal(anyhow!(
            "HTTP 403: Resource not accessible by integration"
        ));
        app.token_received(TokenKind::Registration, Err(refused));
        assert!(dialog(&app).is_none());
        assert!(matches!(
            app.modals.last().map(|m| &m.kind),
            Some(ModalKind::Message { text, error: true, .. }) if text.contains("needs admin access")
        ));
        assert_eq!(app.status.as_ref().unwrap().0, "No runner token");
    }

    #[test]
    fn a_bad_reply_shows_no_token() {
        let mut app = app();
        let reply = Secret::new(format!(r#"{{"token":["{FAKE}"]}}"#));
        let result = crate::gh::token::read_token(reply);
        app.token_received(TokenKind::Registration, result);
        assert!(dialog(&app).is_none());
        assert!(!outside_text(&app).contains(FAKE));
    }
}
