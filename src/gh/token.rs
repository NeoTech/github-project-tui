//! Runner registration and removal tokens. A token lets a machine join (or leave)
//! the repository as a runner, so it is kept in a `Secret` and never put into an
//! error message.

use anyhow::{Result, anyhow};
use serde::Deserialize;

use super::Gh;

/// Text that must not be shown, saved or logged by accident: it has no `Clone`
/// or `Display`, its `Debug` hides it, and its bytes are overwritten when dropped.
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Self {
        Secret(text)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    /// Used by `config.sh` to add a runner.
    Registration,
    /// Used by `config.sh remove` to take a runner off the repository.
    Removal,
}

impl TokenKind {
    pub fn name(self) -> &'static str {
        match self {
            TokenKind::Registration => "registration",
            TokenKind::Removal => "removal",
        }
    }

    fn path(self) -> &'static str {
        match self {
            TokenKind::Registration => "actions/runners/registration-token",
            TokenKind::Removal => "actions/runners/remove-token",
        }
    }
}

pub struct RunnerToken {
    pub token: Secret,
    /// As GitHub wrote it, e.g. `2026-12-05T15:04:05.000+01:00`.
    pub expires_at: String,
}

#[derive(Deserialize)]
struct Reply {
    token: String,
    #[serde(default)]
    expires_at: String,
}

/// Reads GitHub's reply. A reply that cannot be read is not quoted, since it may
/// hold the token.
pub fn read_token(reply: Secret) -> Result<RunnerToken> {
    let Ok(Reply { token, expires_at }) = serde_json::from_str::<Reply>(reply.expose()) else {
        return Err(anyhow!(
            "GitHub's reply did not hold a token. It is not shown here, as it may hold one."
        ));
    };
    let token = Secret::new(token);
    if token.expose().is_empty() {
        return Err(anyhow!("GitHub's reply held an empty token."));
    }
    // The token goes unquoted into a command the user pastes into a shell.
    if !token
        .expose()
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.+/=".contains(&b))
    {
        return Err(anyhow!(
            "GitHub's reply held a token with unexpected characters. It is not shown here."
        ));
    }
    Ok(RunnerToken { token, expires_at })
}

/// Explains a refusal: the token calls need admin access to the repository.
pub fn explain_refusal(error: anyhow::Error) -> anyhow::Error {
    let text = format!("{error:#}");
    let refused = text.contains("HTTP 403") || text.contains("HTTP 404");
    if refused && !text.to_lowercase().contains("rate limit") {
        anyhow!(
            "A runner token needs admin access to the repository, or a token with \
             the administration permission.\n\nGitHub said: {text}"
        )
    } else {
        error
    }
}

/// Seconds since the epoch of an ISO 8601 time with `Z` or a `+hh:mm` offset.
pub fn expiry_epoch(stamp: &str) -> Option<i64> {
    let local = crate::stats::epoch(stamp)?;
    let rest = stamp.get(19..)?;
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match rest.as_bytes().first() {
        Some(b'Z') | None => 0,
        Some(&sign @ (b'+' | b'-')) => {
            let n = |a: usize, b: usize| rest.get(a..b)?.parse::<i64>().ok();
            let seconds = n(1, 3)? * 3600 + n(4, 6)? * 60;
            if sign == b'+' { seconds } else { -seconds }
        }
        _ => return None,
    };
    Some(local - offset)
}

impl Gh {
    /// Creates a new runner token on GitHub. Each call makes a new token.
    pub fn runner_token(&self, kind: TokenKind) -> Result<RunnerToken> {
        let reply = Secret::new(
            self.api("POST", kind.path(), None)
                .map_err(explain_refusal)?,
        );
        read_token(reply)
    }

    /// The repository's address in the browser, which `config.sh --url` takes.
    pub fn web_url(&self) -> String {
        match self.host_and_path() {
            (Some(host), path) => format!("https://{host}/{path}"),
            (None, path) => format!("https://github.com/{path}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE: &str = "FAKE-TOKEN-0000";

    #[test]
    fn reads_a_token() {
        let reply = format!(r#"{{"token":"{FAKE}","expires_at":"2026-12-05T15:04:05Z"}}"#);
        let t = read_token(Secret::new(reply)).unwrap();
        assert_eq!(t.token.expose(), FAKE);
        assert_eq!(t.expires_at, "2026-12-05T15:04:05Z");
    }

    #[test]
    fn a_bad_reply_is_not_quoted() {
        for reply in [
            format!(r#"{{"token":["{FAKE}"]}}"#),
            format!(r#"{{"tokn":"{FAKE}"}}"#),
            format!(r#"{{"token":"{FAKE}","expires_at":7"#),
            format!("{FAKE} not json"),
            r#"{"token":""}"#.to_string(),
            format!(r#"{{"token":"{FAKE}; rm -rf ~"}}"#),
            format!(r#"{{"token":"{FAKE}\nwhoami"}}"#),
        ] {
            let e = read_token(Secret::new(reply.clone())).err().unwrap();
            let text = format!("{e:#} {e:?}");
            assert!(!text.contains(FAKE), "{reply}: {text}");
            assert!(!text.contains("FAKE"), "{reply}: {text}");
        }
    }

    #[test]
    fn a_secret_hides_itself() {
        let s = Secret::new(FAKE.to_string());
        assert_eq!(format!("{s:?}"), "Secret(hidden)");
    }

    #[test]
    fn explains_no_access() {
        let e = explain_refusal(anyhow!("HTTP 403: Resource not accessible by integration"));
        assert!(format!("{e:#}").contains("needs admin access"));
        let e = explain_refusal(anyhow!("HTTP 403: API rate limit exceeded"));
        assert!(!format!("{e:#}").contains("admin"));
        let e = explain_refusal(anyhow!("connection refused"));
        assert_eq!(format!("{e:#}"), "connection refused");
    }

    #[test]
    fn reads_expiry_with_an_offset() {
        let utc = expiry_epoch("2026-12-05T15:04:05Z").unwrap();
        assert_eq!(expiry_epoch("2026-12-05T16:04:05.123+01:00"), Some(utc));
        assert_eq!(expiry_epoch("2026-12-05T07:04:05-08:00"), Some(utc));
        assert_eq!(expiry_epoch("2026-12-05T15:04:05"), Some(utc));
        assert_eq!(expiry_epoch("soon"), None);
    }

    #[test]
    fn web_address_keeps_the_host() {
        assert_eq!(Gh::fake("gh").web_url(), "https://github.com/octo/demo");
        let mut gh = Gh::fake("gh");
        gh.repo = "ghe.example.com/octo/demo".into();
        assert_eq!(gh.web_url(), "https://ghe.example.com/octo/demo");
    }
}
