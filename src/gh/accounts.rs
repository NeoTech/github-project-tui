//! Who is signed in and which repositories they can reach.

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use super::{Gh, exec, parse, program};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RepoSummary {
    pub full_name: String,
    pub private: bool,
    pub archived: bool,
    pub fork: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    /// Everything the user owns, collaborates on or reaches through an organization.
    Everything,
    /// The user's own repositories.
    Own,
    Organization(String),
}

impl Scope {
    fn endpoint(&self) -> String {
        const PAGE: &str = "per_page=100&sort=pushed";
        match self {
            Scope::Everything => format!("user/repos?{PAGE}"),
            Scope::Own => format!("user/repos?affiliation=owner&{PAGE}"),
            Scope::Organization(name) => {
                format!("orgs/{}/repos?{PAGE}", super::encode_segment(name))
            }
        }
    }
}

impl Gh {
    /// A handle that is not tied to any repository yet.
    pub fn detached() -> Gh {
        Gh {
            program: program(),
            repo: String::new(),
        }
    }

    pub fn host(&self) -> Option<&str> {
        self.host_and_path().0
    }

    fn account_args<'a>(&'a self, mut args: Vec<&'a str>) -> Vec<&'a str> {
        if let Some(host) = self.host() {
            args.extend(["--hostname", host]);
        }
        args
    }

    pub fn login(&self) -> Result<String> {
        let args = self.account_args(vec!["api", "user"]);
        let v: Value = parse(&exec(&self.program, &args, None)?)?;
        Ok(v["login"].as_str().unwrap_or_default().to_string())
    }

    pub fn organizations(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Org {
            login: String,
        }
        let orgs: Vec<Org> = self.pages("user/orgs?per_page=100")?;
        Ok(orgs.into_iter().map(|o| o.login).collect())
    }

    /// Repositories in a scope, most recently pushed first.
    pub fn repositories(&self, scope: &Scope) -> Result<Vec<RepoSummary>> {
        self.pages(&scope.endpoint())
    }

    /// Resolves `owner/name` on the same server as this handle.
    pub fn sibling(host: Option<&str>, full_name: &str) -> Result<(Gh, super::RepoInfo)> {
        match host {
            Some(h) if full_name.matches('/').count() == 1 => {
                Gh::connect(Some(&format!("{h}/{full_name}")))
            }
            _ => Gh::connect(Some(full_name)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_listing_endpoints() {
        assert!(Scope::Own.endpoint().contains("affiliation=owner"));
        assert!(
            Scope::Organization("a/b".into())
                .endpoint()
                .starts_with("orgs/a%2Fb/repos?")
        );
    }
}
