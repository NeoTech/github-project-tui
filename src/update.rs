//! `issues-board self-update`: replaces this program with the latest release.
//! Releases are public, so this uses plain HTTPS through the system's `curl` and
//! needs neither `gh` nor a GitHub account.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

const BIN: &str = "issues-board";
const CHECKSUMS: &str = "SHA256SUMS";

const USAGE: &str = "Usage: issues-board self-update [--check] [--force]

  --check   only report whether a newer release exists
  --force   install the latest release even if it is not newer";

/// `owner/name` of the repository the releases come from.
fn release_repo() -> Result<&'static str> {
    env!("CARGO_PKG_REPOSITORY")
        .strip_prefix("https://github.com/")
        .context("this build does not say where its releases are")
}

/// The release target matching this build.
fn target() -> Option<&'static str> {
    let arm = cfg!(target_arch = "aarch64");
    if !arm && !cfg!(target_arch = "x86_64") {
        return None;
    }
    if cfg!(target_os = "macos") {
        Some("universal-apple-darwin")
    } else if cfg!(windows) {
        (!arm).then_some("x86_64-pc-windows-msvc")
    } else if cfg!(target_os = "linux") {
        Some(match (arm, cfg!(target_env = "musl")) {
            (false, false) => "x86_64-unknown-linux-gnu",
            (false, true) => "x86_64-unknown-linux-musl",
            (true, false) => "aarch64-unknown-linux-gnu",
            (true, true) => "aarch64-unknown-linux-musl",
        })
    } else {
        None
    }
}

fn archive_name(tag: &str, target: &str) -> String {
    let extension = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("{BIN}-{tag}-{target}.{extension}")
}

/// Orders versions; a release sorts after its own prereleases.
fn version(text: &str) -> Option<(u64, u64, u64, bool)> {
    let text = text.strip_prefix('v').unwrap_or(text);
    let (numbers, suffix) = match text.split_once('-') {
        Some((n, s)) => (n, Some(s)),
        None => (text, None),
    };
    let mut parts = numbers.split('.').map(|p| p.parse::<u64>().ok());
    let v = (
        parts.next()??,
        parts.next()??,
        parts.next()??,
        suffix.is_none(),
    );
    parts.next().is_none().then_some(v)
}

/// Finds the checksum of `name` in the contents of a `SHA256SUMS` file.
fn expected_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (sum, file) = line.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(sum)
    })
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A private scratch directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Scratch> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("{BIN}-update-{}-{nanos}", std::process::id()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails if the directory exists, so nobody can prepare it for us.
        builder
            .create(&path)
            .with_context(|| format!("could not create {}", path.display()))?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A tool that comes with the system. On Windows the copies in System32 are used:
/// other versions found first on `PATH` behave differently.
fn system_tool(name: &str) -> PathBuf {
    match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => PathBuf::from(root)
            .join("System32")
            .join(format!("{name}.exe")),
        _ => PathBuf::from(name),
    }
}

/// Runs `curl` over HTTPS only and returns what it printed.
fn curl(args: &[&str]) -> Result<String> {
    let output = Command::new(system_tool("curl"))
        .args(["--proto", "=https", "--tlsv1.2", "-fsSL", "--retry", "2"])
        .args(args)
        .output()
        .context("could not run curl, which self-update needs for downloading")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The tag in the address that `releases/latest` redirects to.
fn tag_of(url: &str) -> Option<&str> {
    let (_, tag) = url.trim().rsplit_once("/releases/tag/")?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    (!tag.is_empty() && tag.chars().all(plain)).then_some(tag)
}

fn latest_tag(repo: &str) -> Result<String> {
    let url = format!("https://github.com/{repo}/releases/latest");
    let printed = curl(&["--head", "--write-out", "\n%{url_effective}", &url])
        .with_context(|| format!("could not reach {url}"))?;
    let last = printed.lines().last().unwrap_or_default();
    tag_of(last)
        .map(str::to_string)
        .with_context(|| format!("{repo} has no published release"))
}

fn extract(archive: &Path, into: &Path) -> Result<()> {
    // The tar that ships with Windows also reads zip.
    let tar = system_tool("tar");
    let status = Command::new(&tar)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
        .with_context(|| format!("could not run {}", tar.display()))?;
    if !status.success() {
        bail!("could not unpack {}", archive.display());
    }
    Ok(())
}

fn update(check: bool, force: bool) -> Result<()> {
    let repo = release_repo()?;
    let current = env!("CARGO_PKG_VERSION");
    println!("Looking for releases of {repo}…");
    let tag = latest_tag(repo)?;
    let tag = tag.as_str();
    let latest = version(tag).ok_or_else(|| anyhow!("cannot read the version in tag {tag}"))?;
    let newer = version(current).is_none_or(|c| latest > c);
    if !newer && !force {
        println!("{BIN} {current} is up to date (latest release: {tag}).");
        return Ok(());
    }
    if check {
        println!("Release {tag} is available; you have {current}.");
        println!("Run `{BIN} self-update` to install it.");
        return Ok(());
    }
    let target = target().context("there are no release builds for this platform")?;
    let name = archive_name(tag, target);
    let scratch = Scratch::new()?;
    println!("Downloading {name}…");
    for file in [name.as_str(), CHECKSUMS] {
        let url = format!("https://github.com/{repo}/releases/download/{tag}/{file}");
        let to = scratch.0.join(file);
        let to = to
            .to_str()
            .context("the temporary directory has an unusable name")?;
        curl(&["--output", to, &url]).with_context(|| format!("could not download {url}"))?;
    }

    let archive = scratch.0.join(&name);
    let sums = std::fs::read_to_string(scratch.0.join(CHECKSUMS)).context("no checksum file")?;
    let wanted = expected_sum(&sums, &name).context("the release lists no checksum for it")?;
    if sha256(&std::fs::read(&archive)?) != wanted.to_ascii_lowercase() {
        bail!("the checksum of {name} does not match; nothing was changed");
    }
    extract(&archive, &scratch.0)?;
    let file = if cfg!(windows) {
        format!("{BIN}.exe")
    } else {
        BIN.to_string()
    };
    let new = scratch.0.join(format!("{BIN}-{tag}-{target}")).join(file);

    // Make sure the new program starts here before giving up the old one.
    let output = Command::new(&new)
        .arg("--version")
        .output()
        .context("the downloaded program does not run on this system; nothing was changed")?;
    if !output.status.success() {
        bail!("the downloaded program does not run on this system; nothing was changed");
    }
    let here = std::env::current_exe().context("cannot tell where this program is")?;
    self_replace::self_replace(&new)
        .with_context(|| format!("could not replace {} (is it writable?)", here.display()))?;
    println!(
        "Updated {} from {current} to {}.",
        here.display(),
        tag.trim_start_matches('v')
    );
    Ok(())
}

pub fn command(args: impl Iterator<Item = String>) -> Result<()> {
    let (mut check, mut force) = (false, false);
    for arg in args {
        match arg.as_str() {
            "--check" => check = true,
            "--force" => force = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown option {other}\n{USAGE}"),
        }
    }
    update(check, force)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_tag_from_the_redirect() {
        let at = |end: &str| format!("https://github.com/o/r/releases{end}");
        assert_eq!(tag_of(&at("/tag/v1.2.3")), Some("v1.2.3"));
        assert_eq!(tag_of(&at("")), None);
        assert_eq!(tag_of(&at("/tag/a%2Fb")), None);
    }

    #[test]
    fn orders_versions() {
        assert!(version("v0.10.0") > version("0.9.9"));
        assert!(version("v1.0.0") > version("v1.0.0-rc.1"));
        assert_eq!(version("v1.0"), None);
        assert_eq!(version("nightly"), None);
    }

    #[test]
    fn names_archives_and_checks_sums() {
        assert_eq!(
            archive_name("v1.2.3", "x86_64-pc-windows-msvc"),
            "issues-board-v1.2.3-x86_64-pc-windows-msvc.zip"
        );
        let sums = "aa  other.tar.gz\nbb  mine.tar.gz\n";
        assert_eq!(expected_sum(sums, "mine.tar.gz"), Some("bb"));
        assert_eq!(expected_sum(sums, "ine.tar.gz"), None);
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(release_repo().unwrap().contains('/'));
        assert!(target().is_some());
    }
}
