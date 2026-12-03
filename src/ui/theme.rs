//! Colours, marks and small text helpers.

use std::sync::OnceLock;

use ratatui::style::{Color, Style};
use ratatui::text::Span;

use crate::stats::{epoch, now};

/// Makes untrusted text safe to place on a single line.
pub fn clean(s: &str) -> String {
    crate::render::sanitize(s).replace('\n', " ")
}

fn truecolor() -> bool {
    static YES: OnceLock<bool> = OnceLock::new();
    *YES.get_or_init(|| {
        let advertised = std::env::var("COLORTERM")
            .is_ok_and(|v| v.contains("truecolor") || v.contains("24bit"));
        // Windows Terminal supports 24-bit colour without advertising it.
        advertised || std::env::var_os("WT_SESSION").is_some()
    })
}

/// A label's own colour, approximated on terminals without 24-bit colour.
pub fn label_color(hex: &str) -> Color {
    let Ok(v) = u32::from_str_radix(hex, 16) else {
        return Color::Magenta;
    };
    let (mut r, mut g, mut b) = ((v >> 16) as u8, (v >> 8) as u8, v as u8);
    // Very dark labels would vanish on a dark background.
    if (r as u32 * 3 + g as u32 * 6 + b as u32) / 10 < 70 {
        (r, g, b) = (r / 2 + 110, g / 2 + 110, b / 2 + 110);
    }
    if truecolor() {
        Color::Rgb(r, g, b)
    } else {
        let step = |c: u8| (c as u16 * 5 + 127) / 255;
        Color::Indexed((16 + 36 * step(r) + 6 * step(g) + step(b)) as u8)
    }
}

pub fn state_mark(state: &str, draft: bool) -> Span<'static> {
    let (mark, color) = match state {
        "OPEN" if draft => ("◌ ", Color::DarkGray),
        "OPEN" => ("● ", Color::Green),
        "MERGED" => ("◆ ", Color::Magenta),
        _ => ("✕ ", Color::Red),
    };
    Span::styled(mark, Style::default().fg(color))
}

pub fn outcome_color(outcome: &str) -> Color {
    match outcome.to_ascii_lowercase().as_str() {
        "success" | "completed" | "approved" => Color::Green,
        "failure" | "error" | "timed_out" | "startup_failure" | "changes_requested" => Color::Red,
        "in_progress" | "queued" | "pending" | "waiting" | "requested" | "action_required"
        | "expected" | "review_required" => Color::Yellow,
        _ => Color::DarkGray,
    }
}

pub fn outcome_mark(outcome: &str) -> Span<'static> {
    let color = outcome_color(outcome);
    let mark = match outcome.to_ascii_lowercase().as_str() {
        "success" => "✓ ",
        "failure" | "error" | "timed_out" | "startup_failure" => "✕ ",
        "in_progress" => "◐ ",
        "queued" | "pending" | "waiting" | "requested" | "expected" => "○ ",
        "cancelled" => "⊘ ",
        "skipped" | "neutral" => "- ",
        _ => "? ",
    };
    Span::styled(mark, Style::default().fg(color))
}

fn relative(seconds: i64) -> String {
    match seconds {
        i64::MIN..60 => "just now".into(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        86400..2_592_000 => format!("{}d ago", seconds / 86400),
        2_592_000..31_536_000 => format!("{}mo ago", seconds / 2_592_000),
        _ => format!("{}y ago", seconds / 31_536_000),
    }
}

pub fn ago(stamp: &str) -> String {
    epoch(stamp)
        .map(|then| relative(now() - then))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_elapsed_time() {
        assert_eq!(relative(7200), "2h ago");
    }
}
