# Installs the latest issues-board release for the current user on Windows.
#
# Optional environment variables: ISSUES_BOARD_VERSION (a tag such as v0.1.0),
# ISSUES_BOARD_INSTALL_DIR and ISSUES_BOARD_REPO. Downloads the public release
# archives with the curl.exe that comes with Windows 10 and newer.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $bin = 'issues-board'
    $repo = if ($env:ISSUES_BOARD_REPO) { $env:ISSUES_BOARD_REPO } else { 'NeoTech/github-project-tui' }
    $dir = if ($env:ISSUES_BOARD_INSTALL_DIR) { $env:ISSUES_BOARD_INSTALL_DIR } else { Join-Path $HOME '.local\bin' }
    $curl = Join-Path $env:SystemRoot 'System32\curl.exe'
    if (-not (Test-Path $curl)) { throw 'curl.exe is required (Windows 10 version 1803 or newer)' }
    $fetch = '--proto', '=https', '--tlsv1.2', '-fsSL', '--retry', '2'

    $tag = $env:ISSUES_BOARD_VERSION
    if (-not $tag) {
        # The "latest" page redirects to the tag's own page.
        $url = & $curl @fetch --head -w '\n%{url_effective}' "https://github.com/$repo/releases/latest" | Select-Object -Last 1
        if ($url -match '/releases/tag/([^/]+)$') { $tag = $Matches[1] }
    }
    if (-not $tag) { throw "Could not find a published release of $repo" }
    if ($tag -notmatch '^[A-Za-z0-9._-]+$') { throw "Unexpected release tag: $tag" }

    $name = "$bin-$tag-x86_64-pc-windows-msvc"
    $archive = "$name.zip"
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        Write-Host "Downloading $archive from $repo..."
        foreach ($file in $archive, 'SHA256SUMS') {
            & $curl @fetch -o (Join-Path $tmp $file) "https://github.com/$repo/releases/download/$tag/$file"
            if ($LASTEXITCODE -ne 0) { throw "Download of $file failed" }
        }
        $line = Get-Content (Join-Path $tmp 'SHA256SUMS') | Where-Object { ($_ -split '\s+')[1] -in $archive, "*$archive" }
        if (-not $line) { throw "The release lists no checksum for $archive" }
        $wanted = ($line -split '\s+')[0]
        $actual = (Get-FileHash (Join-Path $tmp $archive) -Algorithm SHA256).Hash
        if ($actual -ne $wanted) { throw 'Checksum mismatch; nothing was installed' }

        Expand-Archive (Join-Path $tmp $archive) -DestinationPath $tmp
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $target = Join-Path $dir "$bin.exe"
        Copy-Item (Join-Path $tmp "$name\$bin.exe") $target -Force
        Write-Host "Installed $(& $target --version) to $target"
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($userPath -split ';') -notcontains $dir) {
        $newPath = (@($userPath, $dir) | Where-Object { $_ }) -join ';'
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Write-Host "Added $dir to your user PATH. Open a new terminal to use it."
    }
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
        Write-Host 'issues-board uses your own GitHub CLI: winget install --id GitHub.cli (then: gh auth login)'
    }
}
