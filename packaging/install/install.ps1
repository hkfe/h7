# Installs H7 on Windows (Windows PowerShell 5.1 or PowerShell 7).
#
#   irm https://h7.dev/install.ps1 | iex
#   & ([scriptblock]::Create((irm https://h7.dev/install.ps1))) -Yes -Dir C:\h7
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Yes
#
# It asks how to install (the latest release, or a build from source) and
# where (%USERPROFILE%\.h7), then downloads the release archive and its
# SHA256SUMS from GitHub, checks the archive's SHA-256 and hands it to the
# updater inside it (h7up install-archive), which installs it the way
# h7 update does: <home>\versions\<version>, <home>\bin, install.json.
# From source it clones staging and runs install.py. -Help lists the
# options. Linux and macOS: install.sh.

param(
    [switch]$Yes,
    [string]$Channel = '',
    [string]$Version = '',
    [string]$Dir = '',
    [switch]$FromSource,
    [switch]$NoPath,
    [switch]$Help
)

function Write-H7Usage {
    Write-Host @'
Installs H7 (https://h7.dev).

  & ([scriptblock]::Create((irm https://h7.dev/install.ps1))) [options]

  -Yes            Ask nothing: take the defaults and the options given
  -Channel NAME   stable (the latest release; the default), or nightly
                  (a build of staging, every night; h7 update then
                  follows it)
  -Version X      Install release X (0.3.0) instead of the latest
  -Dir PATH       Install into PATH (default: $env:H7_HOME, else ~\.h7)
  -FromSource     Clone the staging branch and build it (needs git,
                  Rust and Node.js with npm, or Bun)
  -NoPath         Leave your PATH alone
  -Help           Show this

With no console to ask on (in CI, say), it takes the defaults and says so.
Every way needs Python 3.9 or newer: h7 update and plugins use it too.
'@
}

function Test-H7Console {
    if (-not [Environment]::UserInteractive) { return $false }
    try { if ([Console]::IsInputRedirected) { return $false } } catch { }
    foreach ($a in [Environment]::GetCommandLineArgs()) {
        if ($a -like '-NonI*') { return $false }
    }
    return $true
}

function Find-H7Python {
    $tries = @(@('py', '-3'), @('python'), @('python3'))
    foreach ($try in $tries) {
        $cmd = Get-Command $try[0] -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $cmd) { continue }
        $exe = $cmd.Source
        $pre = @($try | Select-Object -Skip 1)
        try {
            $ErrorActionPreference = 'Continue'
            $out = & $exe @pre -c 'import sys; print(sys.version_info >= (3, 9))' 2>$null
            if ($LASTEXITCODE -eq 0 -and "$out".Trim() -eq 'True') {
                return @{ Exe = $exe; Pre = $pre }
            }
        } catch { }
    }
    return $null
}

function Get-H7Download([string]$Url, [string]$OutFile) {
    Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing -Headers @{ 'User-Agent' = 'h7-install' }
}

function Install-H7 {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $repo = 'hkfe/h7'
    # Overridden by the tests, which serve a fake release on 127.0.0.1.
    $api = if ($env:H7_RELEASES_API) { $env:H7_RELEASES_API } else { "https://api.github.com/repos/$repo" }
    $download = if ($env:H7_RELEASES_DOWNLOAD) { $env:H7_RELEASES_DOWNLOAD } else { "https://github.com/$repo/releases/download" }
    $cloneUrl = if ($env:H7_CLONE_URL) { $env:H7_CLONE_URL } else { "https://github.com/$repo.git" }
    $branch = 'staging'

    if ($Help) { Write-H7Usage; return }
    $fromSrc = [bool]$FromSource
    $ver = $Version
    # PowerShell matches -Channel case-blind; h7up takes it in lowercase.
    $chan = $Channel.ToLowerInvariant()
    $ask = (-not $Yes) -and (Test-H7Console)
    if (-not $Yes -and -not $ask) {
        Write-Host 'note: no console to ask on, so taking the defaults (see -Help for the options)'
    }

    # --- What and where ---
    switch ($chan) {
        '' { }
        'stable' { }
        'nightly' { }
        'source' { $fromSrc = $true }
        default { throw "unknown channel $chan (stable or nightly)" }
    }
    if (-not $fromSrc -and -not $chan -and -not $ver -and $ask) {
        Write-Host 'How do you want to install H7?'
        Write-Host '  1) stable   the latest release (recommended)'
        Write-Host '  2) nightly  a build of staging, every night (may be broken)'
        Write-Host '  3) source   clone staging and build it (needs git, Rust, Node.js)'
        while ($true) {
            $answer = Read-Host 'Choice [1]'
            if (-not $answer) { $answer = '1' }
            if ($answer -eq '1' -or $answer -eq 'stable') { break }
            if ($answer -eq '3' -or $answer -eq 'source') { $fromSrc = $true; break }
            if ($answer -eq '2' -or $answer -eq 'nightly') { $chan = 'nightly'; break }
            Write-Host 'Choose 1, 2 or 3.'
        }
    }
    if (-not $chan) { $chan = 'stable' }
    if ($fromSrc -and $ver) { throw '-Version picks a release; it does not go with -FromSource' }
    if ($chan -eq 'nightly' -and $ver) { throw '-Version picks a release; it does not go with -Channel nightly' }

    $defaultDir = if ($env:H7_HOME) { $env:H7_HOME } else { Join-Path $env:USERPROFILE '.h7' }
    $home7 = $Dir
    if (-not $home7 -and $ask) {
        $home7 = Read-Host "Install folder [$defaultDir]"
    }
    if (-not $home7) { $home7 = $defaultDir }
    $home7 = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($home7).TrimEnd('\')
    $bin = Join-Path $home7 'bin'

    $addPath = $false
    if (-not $NoPath) {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $there = @("$userPath".Split(';') | Where-Object { $_.TrimEnd('\') -eq $bin }).Count -gt 0
        if ($there) { $addPath = $true }
        elseif ($ask) {
            $answer = Read-Host "Add $bin to your PATH? [Y/n]"
            $addPath = (-not $answer) -or ($answer -match '^(y|yes)$')
        } else { $addPath = $true }
    }
    $pathFlag = if ($addPath) { '--path' } else { '--no-path' }

    # --- Python ---
    $py = Find-H7Python
    if (-not $py) {
        throw 'H7 needs Python 3.9 or newer (for this install, h7 update and plugins), and none was found (tried py -3, python and python3). Install it from https://www.python.org/downloads/ (or: winget install Python.Python.3.12), open a new PowerShell and run this again.'
    }
    $env:PYTHONDONTWRITEBYTECODE = '1'

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('h7-install-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        if ($fromSrc) {
            # --- From source ---
            $missing = @()
            if (-not (Get-Command git -ErrorAction SilentlyContinue)) { $missing += 'git (https://git-scm.com)' }
            if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $missing += 'Rust 1.95 or newer (cargo; https://rustup.rs)' }
            $bun = Get-Command bun -ErrorAction SilentlyContinue
            $node = (Get-Command node -ErrorAction SilentlyContinue) -and (Get-Command npm -ErrorAction SilentlyContinue)
            if (-not $bun -and -not $node) { $missing += 'Node.js with npm (https://nodejs.org) or Bun' }
            if ($missing.Count -gt 0) {
                throw ('building H7 needs what is missing here: ' + ($missing -join ', ') + '. Install it and run this again, or install a release instead.')
            }
            $src = Join-Path $home7 'src'
            if (-not (Test-Path (Join-Path $src '.git'))) {
                Write-Host "cloning $cloneUrl ($branch) into $src"
                New-Item -ItemType Directory -Force -Path $home7 | Out-Null
                $env:GIT_TERMINAL_PROMPT = '0'
                & git clone --quiet --branch $branch $cloneUrl $src
                if ($LASTEXITCODE -ne 0) { throw 'git clone failed' }
            }
            # A copy of install.py, run from outside the clone, brings the
            # clone up to date (fast-forward only) before it builds.
            Copy-Item (Join-Path $src 'install.py') (Join-Path $tmp 'install.py')
            $yesFlag = if ($addPath) { '--yes' } else { '--no-path' }
            & $py.Exe @($py.Pre + @((Join-Path $tmp 'install.py'), '--home', $home7, $yesFlag))
            if ($LASTEXITCODE -ne 0) { throw 'install.py failed (see above)' }
        } else {
            # --- From a release ---
            $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
            # An x64 PowerShell on an Arm PC says AMD64 here, and gets the
            # x64 build, which Windows runs under emulation.
            $target = switch ($arch) {
                'AMD64' { 'x86_64-pc-windows-msvc' }
                'ARM64' { 'aarch64-pc-windows-msvc' }
                default { throw "there is no release build of H7 for Windows $arch (builds: Windows x86-64 and Arm64). Build it from source instead: -FromSource" }
            }
            try {
                [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            } catch { }
            $sums = Join-Path $tmp 'SHA256SUMS'
            if ($chan -eq 'nightly') {
                # The rolling release `nightly`: its SHA256SUMS names this
                # target's archive, and so its version. No API call.
                $base = "$download/nightly"
                try { Get-H7Download "$base/SHA256SUMS" $sums }
                catch { throw "cannot download $base/SHA256SUMS: is a nightly build published? See https://github.com/$repo/releases/tag/nightly" }
                $name = $null
                $suffix = "-$target.zip"
                foreach ($line in Get-Content $sums) {
                    if ($line -match '^[0-9a-fA-F]{64}\s+\*?(.+?)\s*$') {
                        $n = $Matches[1]
                        if ($n.StartsWith('h7-') -and -not $n.StartsWith('h7-server-') -and $n.EndsWith($suffix) -and $n.Length -gt $suffix.Length + 3) { $name = $n; break }
                    }
                }
                if (-not $name) { throw "the nightly build has no archive for $target" }
                $ver = $name.Substring(3, $name.Length - 3 - $suffix.Length)
                $release = 'the nightly build'
            } else {
                if (-not $ver) {
                    try {
                        $latest = Invoke-RestMethod -Uri "$api/releases/latest" -UseBasicParsing -Headers @{ 'User-Agent' = 'h7-install' }
                    } catch {
                        throw "cannot ask $api for the latest release (offline, or GitHub's limit of 60 requests an hour is used up). Try again later, or pass -Version X"
                    }
                    if (-not $latest.tag_name) { throw "$api/releases/latest named no release" }
                    $ver = [string]$latest.tag_name
                }
                $ver = $ver -replace '^v', ''
                $name = "h7-$ver-$target.zip"
                $base = "$download/v$ver"
                $release = "release v$ver"
                try { Get-H7Download "$base/SHA256SUMS" $sums }
                catch { throw "cannot download $base/SHA256SUMS: is there a release v${ver}? See https://github.com/$repo/releases" }
            }
            Write-Host "installing h7 $ver ($target) into $home7"
            $expected = $null
            foreach ($line in Get-Content $sums) {
                if ($line -match '^([0-9a-fA-F]{64})\s+\*?(.+?)\s*$' -and $Matches[2] -eq $name) { $expected = $Matches[1].ToLower(); break }
            }
            if (-not $expected) { throw "$release has no build for $target (SHA256SUMS does not list $name)" }
            Write-Host "downloading $name"
            $archive = Join-Path $tmp $name
            try { Get-H7Download "$base/$name" $archive }
            catch { throw "cannot download $base/$name" }
            # .NET, not Get-FileHash: its module may not load when PowerShell 7
            # started this Windows PowerShell.
            $sha = [Security.Cryptography.SHA256]::Create()
            $stream = [IO.File]::OpenRead($archive)
            try { $got = (($sha.ComputeHash($stream) | ForEach-Object { $_.ToString('x2') }) -join '') }
            finally { $stream.Dispose(); $sha.Dispose() }
            if ($got -ne $expected) {
                throw ("SHA-256 MISMATCH: $name is not the file $release lists.`n" +
                    "  downloaded: $got`n  SHA256SUMS: $expected`n" +
                    "Nothing was installed. Try again later; if it happens again, report it at https://github.com/$repo/issues")
            }
            Write-Host ("checked its SHA-256 (" + $got.Substring(0, 12) + "...)")

            # The updater in the archive installs it, so a release install is
            # recorded exactly as h7 update records one.
            $x = Join-Path $tmp 'x'
            $prefix = "h7-$ver-$target/h7up/"
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [IO.Compression.ZipFile]::OpenRead($archive)
            try {
                foreach ($entry in $zip.Entries) {
                    $path = $entry.FullName -replace '\\', '/'
                    if (-not $path.StartsWith($prefix) -or $path.EndsWith('/') -or $path.Contains('..')) { continue }
                    $dest = Join-Path $x ($path -replace '/', '\')
                    New-Item -ItemType Directory -Force -Path (Split-Path $dest) | Out-Null
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $dest, $true)
                }
            } finally { $zip.Dispose() }
            $h7up = Join-Path $x "h7-$ver-$target\h7up"
            if (-not (Test-Path (Join-Path $h7up '__main__.py'))) {
                throw "$name holds no h7up (the updater); it cannot be installed this way"
            }
            # Windows PowerShell turns a native program's redirected stderr
            # into errors, which 'Stop' would throw.
            $ErrorActionPreference = 'Continue'
            & $py.Exe @($py.Pre + @('-I', '-B', $h7up, 'install-archive', '--help')) *> $null
            $helpCode = $LASTEXITCODE
            $ErrorActionPreference = 'Stop'
            if ($helpCode -ne 0) {
                throw "h7 $ver is older than this installer: its updater cannot install a release. Install a newer -Version, or build from source: -FromSource"
            }
            & $py.Exe @($py.Pre + @('-I', '-B', $h7up, 'install-archive', $archive, '--sums', $sums, '--home', $home7, '--channel', $chan, $pathFlag))
            if ($LASTEXITCODE -ne 0) { throw 'the install failed (see above)' }
        }
    } finally {
        Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
    }
    if ($addPath) {
        # This PowerShell too, not only new terminals: first, so an older h7
        # further on cannot shadow it here.
        $rest = @($env:Path.Split(';') | Where-Object { $_ -and $_.TrimEnd('\') -ne $bin })
        $env:Path = (@($bin) + $rest) -join ';'
        $found = Get-Command h7 -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($found -and (Split-Path $found.Source).TrimEnd('\') -eq $bin) {
            Write-Host "h7 runs in this PowerShell now ($($found.Source))"
        } elseif ($found) {
            Write-Host "warning: in this PowerShell h7 runs $($found.Source), not the one in $bin"
        } else {
            Write-Host "warning: h7 does not resolve in this PowerShell; run $bin\h7.cmd"
        }
    }
    Write-Host ''
    Write-Host 'Done. Run h7 to start (it needs Claude Code, signed in). Later: h7 update.'
}

$h7Failed = $false
try {
    Install-H7
} catch {
    Write-Host ('error: ' + $_.Exception.Message) -ForegroundColor Red
    $h7Failed = $true
}
# Run as a file, say how it went. Through iex, never exit: that would
# close the window it runs in.
if ($PSCommandPath -and $h7Failed) { exit 1 }
