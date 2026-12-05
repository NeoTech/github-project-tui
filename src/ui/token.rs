//! The runner token dialog. The token shows as a mask until `s` is pressed.

use ratatui::Frame;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::TokenDialog;
use crate::gh::token::{TokenKind, expiry_epoch};
use crate::render::sanitize;
use crate::stats::now;

use super::detail::wrap;
use super::dialogs::{centered, frame_block, popup};

fn expiry(stamp: &str, now: i64) -> String {
    let left = match expiry_epoch(stamp).map(|t| t - now) {
        Some(s) if s >= 7200 => format!(" (in {} h)", s / 3600),
        Some(s) if s >= 120 => format!(" (in {} min)", s / 60),
        Some(s) if s > 0 => " (in a minute)".to_string(),
        Some(_) => " (expired)".to_string(),
        None => String::new(),
    };
    format!("{}{left}", sanitize(stamp))
}

pub fn lines(d: &TokenDialog, now: i64) -> Vec<Line<'static>> {
    let key = |k: &str| Span::styled(format!("{k:<9}"), Style::default().fg(Color::DarkGray));
    let code = Style::default().fg(Color::Yellow);
    let token = sanitize(d.visible_token());
    let action = match d.kind {
        TokenKind::Registration => "Add a runner",
        TokenKind::Removal => "Remove a runner",
    };
    vec![
        Line::from(vec![
            key("Token"),
            Span::styled(token.clone(), code.add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            key("Expires"),
            Span::raw(expiry(&d.token.expires_at, now)),
        ]),
        Line::default(),
        Line::raw(format!("{action} on Linux or macOS:")),
        Line::styled(sanitize(&d.command(false, &token)), code),
        Line::raw("On Windows:"),
        Line::styled(sanitize(&d.command(true, &token)), code),
        Line::default(),
        Line::styled(
            "Keep it secret. Closing this dialog forgets the token.",
            Style::default().fg(Color::DarkGray),
        ),
    ]
}

pub fn draw(f: &mut Frame, d: &TokenDialog) {
    let lines = lines(d, now());
    let widest = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
    let width = (widest + 4)
        .clamp(72, 110)
        .min(f.area().width.saturating_sub(2));
    let lines = wrap(lines, width.saturating_sub(4) as usize);
    let area = centered(f.area(), width, lines.len() as u16 + 2);
    let show = if d.shown { "s hide" } else { "s show" };
    let title = format!("Runner {} token", d.kind.name());
    let block = frame_block(&title, Color::Magenta).title_bottom(format!(
        " {show} · t copy token · c copy command · w Windows · Esc close "
    ));
    popup(f, area, block, lines, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gh::token::{RunnerToken, Secret};

    const FAKE: &str = "FAKE-RUNNER-TOKEN-0000";

    fn dialog(shown: bool) -> TokenDialog {
        TokenDialog {
            kind: TokenKind::Registration,
            token: RunnerToken {
                token: Secret::new(FAKE.into()),
                expires_at: "2026-12-05T16:00:00+01:00".into(),
            },
            url: "https://github.com/octo/demo".into(),
            shown,
        }
    }

    fn text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn hides_the_token_in_every_line() {
        let now = expiry_epoch("2026-12-05T14:01:00Z").unwrap();
        let shown = text(&lines(&dialog(false), now));
        assert!(!shown.contains(FAKE), "{shown}");
        assert!(shown.contains("Token    ••••••••"));
        assert!(shown.contains("./config.sh --url https://github.com/octo/demo --token ••••"));
        assert!(shown.contains("(in 59 min)"), "{shown}");

        let shown = text(&lines(&dialog(true), now));
        assert!(shown.contains(&format!("Token    {FAKE}")));
        assert!(shown.contains(&format!(
            r".\config.cmd --url https://github.com/octo/demo --token {FAKE}"
        )));
    }

    #[test]
    fn says_when_the_token_expired() {
        assert_eq!(
            expiry(
                "2026-12-05T15:00:00Z",
                expiry_epoch("2026-12-05T15:00:01Z").unwrap()
            ),
            "2026-12-05T15:00:00Z (expired)"
        );
        assert_eq!(expiry("later", 0), "later");
        assert_eq!(
            expiry("1970-01-01T03:00:00Z", 0),
            "1970-01-01T03:00:00Z (in 3 h)"
        );
    }

    #[test]
    fn draws_without_the_token() {
        use ratatui::{Terminal, backend::TestBackend};
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|f| draw(f, &dialog(false))).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains(FAKE));
        assert!(screen.contains("s show"));
    }
}
