#!/bin/sh
# Installs the latest issues-board release for the current user on Linux.
#
# Settings, all optional:
#   ISSUES_BOARD_VERSION      a release tag such as v0.1.0 (default: latest)
#   ISSUES_BOARD_INSTALL_DIR  where to put the program (default: see choose_dir)
#   ISSUES_BOARD_REPO         owner/name to download from
#
# Downloads the public release archives with curl.

set -eu

BIN=issues-board

say() { printf '%s\n' "$*"; }
fail() {
    printf 'install: %s\n' "$*" >&2
    exit 1
}
have() { command -v "$1" >/dev/null 2>&1; }

target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$os" in
        Darwin) fail "there is no macOS release: build it with a recent stable Rust, cargo install --git https://github.com/NeoTech/github-project-tui" ;;
        Linux)
            case "$arch" in
                x86_64 | amd64) arch=x86_64 ;;
                aarch64 | arm64) arch=aarch64 ;;
                *) fail "there is no release for the $arch processor" ;;
            esac
            # The glibc build needs 2.35 or newer; the static build runs anywhere.
            libc=musl
            version=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{print $2}') || version=
            if [ -n "$version" ]; then
                major=${version%%.*}
                minor=${version#*.}
                minor=${minor%%.*}
                if [ "$major" -gt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -ge 35 ]; }; then
                    libc=gnu
                fi
            fi
            say "$arch-unknown-linux-$libc"
            ;;
        *) fail "unsupported system $os; on Windows use install.ps1" ;;
    esac
}

on_path() {
    case ":$PATH:" in
        *":$1:"*) return 0 ;;
        *) return 1 ;;
    esac
}

# A per-user directory: the first usual one already on PATH, else ~/.local/bin.
choose_dir() {
    for dir in "$HOME/.local/bin" "$HOME/bin" "$HOME/.cargo/bin"; do
        if on_path "$dir"; then
            say "$dir"
            return
        fi
    done
    say "$HOME/.local/bin"
}

fetch() { curl --proto '=https' --tlsv1.2 -fsSL --retry 2 "$@"; }

latest_tag() {
    # The "latest" page redirects to the tag's own page.
    url=$(fetch --head -o /dev/null -w '%{url_effective}' \
        "https://github.com/$repo/releases/latest") || return 1
    case "$url" in
        */releases/tag/*) say "${url##*/}" ;;
        *) return 1 ;;
    esac
}

# download TAG DIRECTORY FILE...
download() {
    tag=$1
    into=$2
    shift 2
    for file in "$@"; do
        fetch -o "$into/$file" "https://github.com/$repo/releases/download/$tag/$file" || return 1
    done
}

checksum() {
    if have sha256sum; then
        sha256sum "$1" | awk '{print $1}'
    elif have shasum; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        fail "neither sha256sum nor shasum is available to verify the download"
    fi
}

main() {
    repo=${ISSUES_BOARD_REPO:-NeoTech/github-project-tui}
    [ -n "${HOME:-}" ] || fail "HOME is not set"
    have tar || fail "tar is required"
    have curl || fail "curl is required"

    platform=$(target)
    tag=${ISSUES_BOARD_VERSION:-}
    if [ -z "$tag" ]; then
        tag=$(latest_tag) || tag=
    fi
    [ -n "$tag" ] ||
        fail "could not find a published release of $repo"
    case "$tag" in
        *[!A-Za-z0-9._-]*) fail "unexpected release tag: $tag" ;;
    esac

    name="$BIN-$tag-$platform"
    archive="$name.tar.gz"
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/$BIN.XXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM

    say "Downloading $archive from $repo..."
    download "$tag" "$tmp" "$archive" SHA256SUMS || fail "download failed"

    wanted=$(awk -v f="$archive" '$2 == f || $2 == "*" f {print $1}' "$tmp/SHA256SUMS")
    [ -n "$wanted" ] || fail "the release lists no checksum for $archive"
    [ "$(checksum "$tmp/$archive")" = "$wanted" ] || fail "checksum mismatch; nothing was installed"

    tar -xzf "$tmp/$archive" -C "$tmp"
    "$tmp/$name/$BIN" --version >/dev/null || fail "the downloaded program does not run here"

    dir=${ISSUES_BOARD_INSTALL_DIR:-$(choose_dir)}
    mkdir -p "$dir"
    # Copy beside the destination, then rename, so a running copy is not disturbed.
    cp "$tmp/$name/$BIN" "$dir/.$BIN.new"
    chmod 755 "$dir/.$BIN.new"
    mv -f "$dir/.$BIN.new" "$dir/$BIN"

    say "Installed $("$dir/$BIN" --version) to $dir/$BIN"
    if ! on_path "$dir"; then
        say ""
        say "$dir is not on your PATH. Add this line to your shell profile"
        say "(~/.profile, ~/.bashrc or ~/.zshrc):"
        say "    export PATH=\"$dir:\$PATH\""
    fi
    if ! have gh; then
        say ""
        say "issues-board uses your own GitHub CLI: https://cli.github.com (then: gh auth login)"
    fi
}

# Nothing runs until the whole script has arrived.
main "$@"
