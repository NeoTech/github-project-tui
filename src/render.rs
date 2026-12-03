//! Text sanitising and lightweight syntax highlighting into ratatui `Line`s.
//! Only the 16 basic ANSI colours are used so output looks right everywhere.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Strip escape sequences and control characters from untrusted text.
/// Keeps `\n`, expands `\t` to 4 spaces, drops `\r`.
pub fn sanitize(s: &str) -> String {
    clean(s, true)
}

fn clean(s: &str, expand_tabs: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' => out.push('\n'),
            '\t' if expand_tabs => out.push_str("    "),
            '\t' => out.push('\t'),
            // ESC-introduced sequences, and their 8-bit C1 equivalents.
            '\x1b' | '\u{9b}' | '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
                let kind = if c == '\x1b' {
                    it.next()
                } else {
                    Some(((c as u8) - 0x40) as char)
                };
                match kind {
                    // CSI: parameters/intermediates then a final byte 0x40..=0x7e.
                    Some('[') => {
                        for n in it.by_ref() {
                            if ('\x40'..='\x7e').contains(&n) {
                                break;
                            }
                        }
                    }
                    // OSC / DCS / SOS / PM / APC: string terminated by BEL or ST.
                    Some(']' | 'P' | 'X' | '^' | '_') => {
                        while let Some(n) = it.next() {
                            if n == '\x07' || n == '\u{9c}' {
                                break;
                            }
                            if n == '\x1b' {
                                if it.peek() == Some(&'\\') {
                                    it.next();
                                }
                                break;
                            }
                        }
                    }
                    // Two-char escapes (ESC c, ESC 7, ESC ( B ...).
                    Some('(' | ')' | '*' | '+' | '#' | '%') => {
                        it.next();
                    }
                    _ => {}
                }
            }
            // Bidi overrides/isolates can visually reorder text (Trojan Source).
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn st(fg: Color) -> Style {
    Style::default().fg(fg)
}
fn dim() -> Style {
    st(Color::DarkGray)
}
fn span(s: impl Into<String>, style: Style) -> Span<'static> {
    Span::styled(s.into(), style)
}

/// Plain text, sanitised, one `Line` per source line.
pub fn plain(src: &str) -> Vec<Line<'static>> {
    sanitize(src)
        .lines()
        .map(|l| Line::raw(l.to_string()))
        .collect()
}

// ---------------------------------------------------------------- markdown

/// Lightweight markdown highlighter. One output line per source line, except that
/// lines consisting solely of an HTML comment (e.g. issue template hints) are dropped.
pub fn markdown(src: &str) -> Vec<Line<'static>> {
    let text = sanitize(src);
    let mut out = Vec::new();
    let mut fence: Option<String> = None;
    let mut in_comment = false;
    for raw in text.lines() {
        if let Some(f) = &fence {
            if raw.trim_start().starts_with(f.as_str()) {
                fence = None;
                out.push(Line::from(span(raw, dim())));
            } else {
                out.push(Line::from(span(raw, st(Color::Yellow))));
            }
            continue;
        }
        // Remove HTML comments, which may span lines.
        let (line, had_comment) = strip_comments(raw, &mut in_comment);
        if had_comment && line.trim().is_empty() {
            continue;
        }
        let t = line.trim_start();
        let indent = &line[..line.len() - t.len()];
        if t.starts_with("```") || t.starts_with("~~~") {
            let ch = &t[..1];
            let n = t.chars().take_while(|c| c.to_string() == ch).count();
            fence = Some(ch.repeat(n));
            out.push(Line::from(span(line, dim())));
        } else if is_rule(t) {
            out.push(Line::from(span(
                format!("{indent}{}", "─".repeat(40)),
                dim(),
            )));
        } else if let Some(level) = heading_level(t) {
            let color = match level {
                1 => Color::Magenta,
                2 => Color::Cyan,
                _ => Color::Blue,
            };
            let base = st(color).add_modifier(Modifier::BOLD);
            let mut spans = vec![span(indent, base)];
            spans.extend(inline(t, base));
            out.push(Line::from(spans));
        } else if let Some(rest) = t.strip_prefix('>') {
            let mut spans = vec![span(indent, Style::default())];
            let mut rest = rest;
            spans.push(span("│", dim()));
            while let Some(r) = rest.trim_start().strip_prefix('>') {
                spans.push(span("│", dim()));
                rest = r;
            }
            spans.extend(inline(rest, st(Color::Gray).add_modifier(Modifier::ITALIC)));
            out.push(Line::from(spans));
        } else if let Some((marker, rest)) = list_marker(t) {
            let mut spans = vec![
                span(indent, Style::default()),
                span(marker, st(Color::Yellow)),
            ];
            let (rest, done) = match checkbox(rest) {
                Some((b, r, checked)) => {
                    let c = if checked { Color::Green } else { Color::Yellow };
                    spans.push(span(b, st(c).add_modifier(Modifier::BOLD)));
                    (r, checked)
                }
                None => (rest, false),
            };
            let base = if done {
                dim().add_modifier(Modifier::CROSSED_OUT)
            } else {
                Style::default()
            };
            spans.extend(inline(rest, base));
            out.push(Line::from(spans));
        } else {
            out.push(Line::from(inline(&line, Style::default())));
        }
    }
    out
}

fn strip_comments(line: &str, in_comment: &mut bool) -> (String, bool) {
    let mut out = String::new();
    let mut rest = line;
    let mut had = *in_comment;
    loop {
        if *in_comment {
            match rest.find("-->") {
                Some(i) => {
                    rest = &rest[i + 3..];
                    *in_comment = false;
                }
                None => return (out, true),
            }
        } else {
            match rest.find("<!--") {
                Some(i) => {
                    out.push_str(&rest[..i]);
                    rest = &rest[i + 4..];
                    *in_comment = true;
                    had = true;
                }
                None => {
                    out.push_str(rest);
                    return (out, had);
                }
            }
        }
    }
}

fn is_rule(t: &str) -> bool {
    let s: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    s.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|c| s.chars().all(|x| x.to_string() == *c))
}

fn heading_level(t: &str) -> Option<usize> {
    let n = t.chars().take_while(|&c| c == '#').count();
    ((1..=6).contains(&n) && (t.len() == n || t[n..].starts_with(' '))).then_some(n)
}

/// Returns (marker incl. trailing space, rest) for `- `, `* `, `+ `, `1. `, `1) `.
fn list_marker(t: &str) -> Option<(&str, &str)> {
    let b = t.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && b[1] == b' ' {
        return Some(t.split_at(2));
    }
    let d = t.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&d) && b.len() > d + 1 && matches!(b[d], b'.' | b')') && b[d + 1] == b' ' {
        return Some(t.split_at(d + 2));
    }
    None
}

fn checkbox(rest: &str) -> Option<(&str, &str, bool)> {
    let b = rest.as_bytes();
    if b.len() >= 3 && b[0] == b'[' && b[2] == b']' && (b.len() == 3 || b[3] == b' ') {
        let checked = match b[1] {
            b' ' => false,
            b'x' | b'X' => true,
            _ => return None,
        };
        return Some((&rest[..3], &rest[3..], checked));
    }
    None
}

/// Inline markup: `code`, **bold**, *italic*, [links](url), ![images](url), <autolinks>, \escapes.
fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
    let c: Vec<char> = text.chars().collect();
    let mut spans = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, spans: &mut Vec<Span<'static>>| {
        if !buf.is_empty() {
            spans.push(span(std::mem::take(buf), base));
        }
    };
    let find = |from: usize, pat: &[char]| -> Option<usize> {
        (from..=c.len().saturating_sub(pat.len())).find(|&j| c[j..].starts_with(pat))
    };
    let link = base.fg(Color::Blue).add_modifier(Modifier::UNDERLINED);
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '\\' && i + 1 < c.len() && c[i + 1].is_ascii_punctuation() {
            buf.push(c[i + 1]);
            i += 2;
            continue;
        }
        if ch == '`' {
            let n = c[i..].iter().take_while(|&&x| x == '`').count();
            let tick = vec!['`'; n];
            if let Some(j) = find(i + n, &tick) {
                flush(&mut buf, &mut spans);
                let code: String = c[i + n..j].iter().collect();
                spans.push(span(code, st(Color::Yellow)));
                i = j + n;
                continue;
            }
            buf.extend(&c[i..i + n]);
            i += n;
            continue;
        }
        if (ch == '*' || ch == '_') && c.get(i + 1) == Some(&ch) {
            let pat = [ch, ch];
            if let Some(j) = find(i + 2, &pat).filter(|&j| j > i + 2) {
                flush(&mut buf, &mut spans);
                let inner: String = c[i + 2..j].iter().collect();
                spans.extend(inline(&inner, base.add_modifier(Modifier::BOLD)));
                i = j + 2;
                continue;
            }
        }
        if ch == '*'
            && c.get(i + 1)
                .is_some_and(|x| !x.is_whitespace() && *x != '*')
            && let Some(j) = find(i + 1, &['*']).filter(|&j| !c[j - 1].is_whitespace())
        {
            flush(&mut buf, &mut spans);
            let inner: String = c[i + 1..j].iter().collect();
            spans.extend(inline(&inner, base.add_modifier(Modifier::ITALIC)));
            i = j + 1;
            continue;
        }
        if ch == '[' || (ch == '!' && c.get(i + 1) == Some(&'[')) {
            let open = if ch == '!' { i + 1 } else { i };
            if let Some(close) = find(open + 1, &[']', '('])
                && let Some(end) = find(close + 2, &[')'])
            {
                flush(&mut buf, &mut spans);
                let label: String = c[open + 1..close].iter().collect();
                let url: String = c[close + 2..end].iter().collect();
                if ch == '!' {
                    spans.push(span(format!("[image: {label}]"), base.fg(Color::Magenta)));
                } else {
                    spans.extend(inline(&label, link));
                }
                spans.push(span(format!(" ({url})"), dim()));
                i = end + 1;
                continue;
            }
        }
        if ch == '<'
            && (c[i + 1..].starts_with(&['h', 't', 't', 'p'])
                || c[i + 1..].starts_with(&['m', 'a', 'i', 'l']))
            && let Some(j) = find(i + 1, &['>'])
        {
            flush(&mut buf, &mut spans);
            spans.push(span(c[i + 1..j].iter().collect::<String>(), link));
            i = j + 1;
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    flush(&mut buf, &mut spans);
    spans
}

// ---------------------------------------------------------------- yaml

/// YAML highlighter: keys, strings, scalars, comments, list dashes, block scalars.
pub fn yaml(src: &str) -> Vec<Line<'static>> {
    let text = sanitize(src);
    let mut out = Vec::new();
    // Indentation of the key that opened a `|` / `>` block scalar.
    let mut block: Option<usize> = None;
    for line in text.lines() {
        let t = line.trim_start();
        let ind = line.len() - t.len();
        if let Some(b) = block {
            if t.is_empty() || ind > b {
                out.push(Line::from(span(line, st(Color::Green))));
                continue;
            }
            block = None;
        }
        let mut spans = vec![span(&line[..ind], Style::default())];
        let mut rest = t;
        if rest.starts_with('#') {
            out.push(Line::from(vec![spans.remove(0), span(rest, dim())]));
            continue;
        }
        let mut key_indent = ind;
        while rest == "-" || rest.starts_with("- ") {
            spans.push(span("-", st(Color::Yellow)));
            let r = &rest[1..];
            let after = r.trim_start();
            spans.push(span(&r[..r.len() - after.len()], Style::default()));
            key_indent += rest.len() - after.len();
            rest = after;
        }
        if let Some(k) = key_end(rest) {
            spans.push(span(&rest[..k], st(Color::Cyan)));
            spans.push(span(":", dim()));
            rest = &rest[k + 1..];
        }
        let (val, comment) = split_comment(rest);
        let v = val.trim();
        if v.starts_with('|') || v.starts_with('>') {
            block = Some(key_indent);
        }
        let style = if v.starts_with('"') || v.starts_with('\'') {
            st(Color::Green)
        } else if v.starts_with('|')
            || v.starts_with('>')
            || v.starts_with('&')
            || v.starts_with('*')
            || matches!(
                v,
                "true" | "false" | "null" | "~" | "yes" | "no" | "on" | "off"
            )
            || v.parse::<f64>().is_ok()
        {
            st(Color::Magenta)
        } else {
            Style::default()
        };
        if !val.is_empty() {
            spans.push(span(val, style));
        }
        if !comment.is_empty() {
            spans.push(span(comment, dim()));
        }
        out.push(Line::from(spans));
    }
    out
}

/// Byte index of the `:` ending a mapping key at the start of `s`, if any.
fn key_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let start = match b.first()? {
        q @ (b'"' | b'\'') => 1 + s[1..].find(*q as char)? + 1,
        b'#' | b'{' | b'[' => return None,
        _ => 0,
    };
    let rel = s[start..].find(':')?;
    let k = start + rel;
    let ok_end = k + 1 == s.len() || b[k + 1] == b' ';
    (ok_end && !s[..k].contains(" #")).then_some(k)
}

/// Split a value from a trailing ` #comment`, ignoring `#` inside quotes.
fn split_comment(s: &str) -> (&str, &str) {
    let mut q: Option<char> = None;
    let mut prev = ' ';
    for (i, ch) in s.char_indices() {
        match (q, ch) {
            (None, '"' | '\'') => q = Some(ch),
            (Some(x), _) if x == ch => q = None,
            (None, '#') if prev.is_whitespace() => return (&s[..i], &s[i..]),
            _ => {}
        }
        prev = ch;
    }
    (s, "")
}

// ---------------------------------------------------------------- diff

/// Unified diff colouring.
pub fn diff(src: &str) -> Vec<Line<'static>> {
    sanitize(src)
        .lines()
        .map(|l| {
            let style = if l.starts_with("+++") || l.starts_with("---") {
                Style::default().add_modifier(Modifier::BOLD)
            } else if l.starts_with('+') {
                st(Color::Green)
            } else if l.starts_with('-') {
                st(Color::Red)
            } else if l.starts_with("@@") {
                st(Color::Cyan)
            } else if l.starts_with("diff ") {
                st(Color::Yellow).add_modifier(Modifier::BOLD)
            } else if l.starts_with("index ")
                || l.starts_with('\\')
                || l.starts_with("new file")
                || l.starts_with("deleted file")
                || l.starts_with("similarity")
                || l.starts_with("rename ")
            {
                dim()
            } else {
                Style::default()
            };
            Line::from(span(l, style))
        })
        .collect()
}

// ---------------------------------------------------------------- log

/// `gh run view --log` output: `job\tstep\ttimestamp message`.
pub fn log(src: &str) -> Vec<Line<'static>> {
    let text = clean(src, false);
    text.lines()
        .map(|raw| {
            let mut spans = Vec::new();
            let mut parts: Vec<&str> = raw.splitn(3, '\t').collect();
            let mut msg = parts.pop().unwrap_or("");
            if !parts.is_empty() {
                spans.push(span(format!("{} │ ", parts.join(" › ")), dim()));
            }
            // ISO timestamp such as 2024-05-01T12:34:56.1234567Z
            if let Some((ts, rest)) = msg.split_once(' ')
                && ts.len() >= 20
                && ts.ends_with('Z')
                && ts.as_bytes()[0].is_ascii_digit()
                && ts.contains('T')
            {
                spans.push(span(format!("{ts} "), dim()));
                msg = rest;
            }
            let msg = msg.replace('\t', "    ");
            let lower = msg.to_ascii_lowercase();
            if let Some(name) = msg.strip_prefix("##[group]") {
                spans.push(span(
                    format!("▸ {name}"),
                    st(Color::Cyan).add_modifier(Modifier::BOLD),
                ));
            } else if msg.starts_with("##[endgroup]") {
                spans.push(span(msg, dim()));
            } else if let Some(m) = msg.strip_prefix("##[error]") {
                spans.push(span(
                    format!("Error: {m}"),
                    st(Color::Red).add_modifier(Modifier::BOLD),
                ));
            } else if let Some(m) = msg.strip_prefix("##[warning]") {
                spans.push(span(format!("Warning: {m}"), st(Color::Yellow)));
            } else if let Some(m) = msg.strip_prefix("##[notice]") {
                spans.push(span(format!("Notice: {m}"), st(Color::Blue)));
            } else if let Some(m) = msg.strip_prefix("##[debug]") {
                spans.push(span(m.to_string(), dim()));
            } else if msg.starts_with("[command]") {
                spans.push(span(msg, st(Color::Magenta)));
            } else if lower.starts_with("error")
                || lower.contains("error:")
                || lower.contains("failed")
                || lower.contains("panicked")
            {
                spans.push(span(msg, st(Color::Red)));
            } else if lower.starts_with("warning") || lower.contains("warning:") {
                spans.push(span(msg, st(Color::Yellow)));
            } else {
                spans.push(span(msg, Style::default()));
            }
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }
    fn styled<'a>(l: &'a Line<'static>, needle: &str) -> &'a Span<'static> {
        l.spans.iter().find(|s| s.content.contains(needle)).unwrap()
    }

    #[test]
    fn sanitize_strips_escapes() {
        assert_eq!(sanitize("\x1b[31;1mred\x1b[0m ok"), "red ok");
        assert_eq!(sanitize("a\x1b]0;title\x07b"), "ab");
        assert_eq!(
            sanitize("a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\b"),
            "alinkb"
        );
        assert_eq!(sanitize("x\u{9b}2Jy"), "xy");
        assert_eq!(sanitize("a\r\nb\tc\x07\x08\x00d\u{202e}e"), "a\nb    cde");
        assert_eq!(sanitize("\x1b(Bz\x1bc"), "z");
        assert_eq!(sanitize("unterminated \x1b]0;never"), "unterminated ");
        assert_eq!(sanitize("héllo 日本"), "héllo 日本");
    }

    #[test]
    fn markdown_blocks() {
        let src = "# Title\n\n- [x] done\n- [ ] todo `code`\n1. **bold** and [link](http://e.com)\n> quote\n---\n```rust\n# not heading\n```\n<!-- hidden -->\ntext <!-- hint --> more\n<!--\nmulti\n-->\nend";
        let l = markdown(src);
        let t: Vec<String> = l.iter().map(text).collect();
        assert_eq!(t[0], "# Title");
        assert_eq!(l[0].spans[1].style.fg, Some(Color::Magenta));
        assert_eq!(t[2], "- [x] done");
        assert_eq!(styled(&l[2], "[x]").style.fg, Some(Color::Green));
        assert_eq!(styled(&l[3], "code").style.fg, Some(Color::Yellow));
        assert_eq!(t[3], "- [ ] todo code");
        assert!(
            styled(&l[4], "bold")
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(t[4], "1. bold and link (http://e.com)");
        assert_eq!(styled(&l[4], "link").style.fg, Some(Color::Blue));
        assert_eq!(t[5], "│ quote");
        assert!(t[6].starts_with("───"));
        assert_eq!(l[8].spans[0].style.fg, Some(Color::Yellow)); // code, not heading
        assert_eq!(t[10], "text  more");
        assert_eq!(t[11], "end");
        assert_eq!(l.len(), 12);
    }

    #[test]
    fn markdown_inline_edge_cases() {
        let t = |s: &str| text(&markdown(s)[0]);
        assert_eq!(t("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(t("snake_case_name"), "snake_case_name");
        assert_eq!(t("unclosed `tick"), "unclosed `tick");
        assert_eq!(t("\\*lit\\*"), "*lit*");
        assert_eq!(t("``a`b``"), "a`b");
        assert_eq!(t("see <https://x.y>"), "see https://x.y");
        assert_eq!(t("![alt](u.png)"), "[image: alt] (u.png)");
        assert_eq!(t("[x] not a list"), "[x] not a list");
        assert_eq!(t("#hashtag"), "#hashtag");
        assert_eq!(markdown("\x1b[31m# red").len(), 1);
    }

    #[test]
    fn yaml_colours() {
        let l = yaml(
            "# c\nname: \"CI\" # trailing\non:\n  - push\nrun: |\n  echo a: b\nx: 3\nurl: http://a:b",
        );
        assert_eq!(l[0].spans[1].style.fg, Some(Color::DarkGray));
        assert_eq!(styled(&l[1], "name").style.fg, Some(Color::Cyan));
        assert_eq!(styled(&l[1], "CI").style.fg, Some(Color::Green));
        assert_eq!(styled(&l[1], "# trailing").style.fg, Some(Color::DarkGray));
        assert_eq!(styled(&l[3], "-").style.fg, Some(Color::Yellow));
        assert_eq!(l[5].spans[0].style.fg, Some(Color::Green)); // block scalar body
        assert_eq!(styled(&l[6], "x").style.fg, Some(Color::Cyan));
        assert_eq!(styled(&l[6], "3").style.fg, Some(Color::Magenta));
        assert_eq!(text(&l[7]), "url: http://a:b");
        assert_eq!(styled(&l[7], "url").content, "url");
    }

    #[test]
    fn diff_colours() {
        let l = diff("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n ctx");
        assert_eq!(l[4].spans[0].style.fg, Some(Color::Red));
        assert_eq!(l[5].spans[0].style.fg, Some(Color::Green));
        assert_eq!(l[3].spans[0].style.fg, Some(Color::Cyan));
        assert_eq!(l[1].spans[0].style.fg, None);
    }

    #[test]
    fn log_lines() {
        let src = "build\tRun tests\t2024-05-01T12:34:56.1234567Z ##[group]Run cargo test\n\
                   build\tRun tests\t2024-05-01T12:34:57.0000000Z \x1b[31merror: boom\x1b[0m\n\
                   build\tRun tests\t2024-05-01T12:34:58.0000000Z ##[warning]careful\n\
                   build\tRun tests\t2024-05-01T12:34:58.0000000Z ok\tdone";
        let l = log(src);
        assert_eq!(l[0].spans[0].content, "build › Run tests │ ");
        assert_eq!(l[0].spans[1].style.fg, Some(Color::DarkGray));
        assert_eq!(l[0].spans[2].content, "▸ Run cargo test");
        assert_eq!(l[1].spans[2].content, "error: boom");
        assert_eq!(l[1].spans[2].style.fg, Some(Color::Red));
        assert_eq!(l[2].spans[2].style.fg, Some(Color::Yellow));
        assert_eq!(l[3].spans[2].content, "ok    done");
        assert_eq!(text(&log("plain line")[0]), "plain line");
    }

    #[test]
    fn plain_lines() {
        assert_eq!(
            plain("a\r\n\x1b[1mb\x1b[0m\n")
                .iter()
                .map(text)
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }
}
