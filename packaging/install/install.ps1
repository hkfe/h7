# Installs H7 on Windows (Windows PowerShell 5.1 or PowerShell 7).
#
#   irm https://raw.githubusercontent.com/hkfe/h7/master/packaging/install/install.ps1 | iex
#   & ([scriptblock]::Create((irm <that url>))) -Yes -Dir C:\h7
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Yes
#
# It asks how to install (the latest release, the nightly build, or a build
# from source), where (%USERPROFILE%\.h7) and whether to put it on the PATH,
# then downloads the release archive and its SHA256SUMS from GitHub, checks
# the archive's SHA-256 and hands it to the updater inside it (h7up
# install-archive), which installs it the way h7 update does:
# <home>\versions\<version>, <home>\bin, install.json. From source it clones
# staging and runs install.py. -Uninstall removes it. -Help lists the options.
# Linux and macOS: install.sh.
#
# The file is ASCII: Windows PowerShell reads a file with no BOM in the ANSI
# code page. The few other characters the output uses are made with [char].

param(
    [switch]$Yes,
    [string]$Channel = '',
    [string]$Version = '',
    [string]$Dir = '',
    [switch]$FromSource,
    [switch]$NoPath,
    [switch]$Uninstall,
    [switch]$Help
)

# Everything runs in this script block, so that through iex nothing it
# defines is left behind in the caller's session.
$h7Failed = $false
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $repo = 'hkfe/h7'
    $scriptUrl = "https://raw.githubusercontent.com/$repo/master/packaging/install/install.ps1"
    # Overridden by the tests, which serve a fake release on 127.0.0.1.
    $api = if ($env:H7_RELEASES_API) { $env:H7_RELEASES_API } else { "https://api.github.com/repos/$repo" }
    $download = if ($env:H7_RELEASES_DOWNLOAD) { $env:H7_RELEASES_DOWNLOAD } else { "https://github.com/$repo/releases/download" }
    $cloneUrl = if ($env:H7_CLONE_URL) { $env:H7_CLONE_URL } else { "https://github.com/$repo.git" }
    $branch = 'staging'
    $inv = [Globalization.CultureInfo]::InvariantCulture

    # --- The terminal -------------------------------------------------------

    function Test-H7Console {
        if (-not [Environment]::UserInteractive) { return $false }
        try { if ([Console]::IsInputRedirected) { return $false } } catch { }
        foreach ($a in [Environment]::GetCommandLineArgs()) {
            if ($a -like '-NonI*') { return $false }
        }
        return $true
    }

    $outRedirected = $true
    try { $outRedirected = [Console]::IsOutputRedirected } catch { }
    $vt = $false
    try { $vt = [bool]$Host.UI.SupportsVirtualTerminal } catch { }
    # For the tests and the screenshots: H7_INSTALL_UI=tty draws as on a
    # terminal, =plain draws plain lines; H7_INSTALL_ASK=1 asks on stdin.
    $ui = @{
        Ask   = (-not $Yes) -and (Test-H7Console)
        Tty   = (-not $outRedirected) -and $vt
        Width = 80
        Step  = 0
        Total = 0
        Label = ''
        Open  = $false
        Spin  = 0
        Clock = [Diagnostics.Stopwatch]::StartNew()
    }
    if ($env:H7_INSTALL_UI -eq 'tty') { $ui.Tty = $true }
    if ($env:H7_INSTALL_ASK -eq '1' -and -not $Yes) { $ui.Ask = $true }
    if ($env:H7_INSTALL_UI -eq 'tty' -and $outRedirected) {
        try { [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch { }
    }
    if ($env:H7_INSTALL_UI -eq 'plain') { $ui.Tty = $false }
    $ui.Color = $ui.Tty -and (-not $env:NO_COLOR)
    try { if ($ui.Tty -and [Console]::WindowWidth -gt 0) { $ui.Width = [Console]::WindowWidth } } catch { }
    if ($env:COLUMNS -match '^\d+$') { $ui.Width = [int]$env:COLUMNS }
    $ui.Width = [Math]::Max(40, [Math]::Min($ui.Width, 96))

    # The palette of h7 update (packaging/h7up/ui.py): H7's orange #FF6A1F and
    # greys as 24-bit colour, the console's own green, red and yellow for
    # results.
    $e = [char]27
    $pal = @{
        accent = '38;2;255;106;31'; text = '38;2;236;236;236'; body = '38;2;204;204;204'; dim = '38;2;138;138;138'
        faint = '38;2;95;95;95'; ok = '32'; err = '31'; warn = '33'
    }
    function Paint([string]$s, [string]$c, [switch]$Bold) {
        if (-not $ui.Color -or -not $s) { return $s }
        $b = if ($Bold) { '1;' } else { '' }
        return "$e[${b}$($pal[$c])m$s$e[0m"
    }
    # The classic console's fonts lack the check, the cross and the spinner's
    # braille; Windows Terminal and VS Code have them.
    $fancy = [bool]($env:WT_SESSION -or $env:TERM_PROGRAM -or $env:H7_INSTALL_UI -eq 'tty')
    $marks = if ($fancy) {
        @{ ok = [string][char]0x2713; fail = [string][char]0x2717; warn = [string][char]0x25B2; skip = [string][char]0x2013
            spin = @(0x280B, 0x2819, 0x2839, 0x2838, 0x283C, 0x2834, 0x2826, 0x2827, 0x2807, 0x280F | ForEach-Object { [string][char]$_ }) }
    } else {
        @{ ok = [string][char]0x221A; fail = [string][char]0x00D7; warn = [string][char]0x25B2; skip = '-'
            spin = @('|', '/', '-', '\') }
    }
    $dot = if ($ui.Tty) { ' ' + [char]0x00B7 + ' ' } else { ', ' }

    # Off a console (redirected), Write-Host -NoNewline still ends the line:
    # there, the text goes to stdout as it is.
    function Out-H7([string]$s) { Write-H7Raw ($s + "`n") }
    function Write-H7Raw([string]$s) {
        if ($outRedirected) { [Console]::Out.Write($s.Replace("`n", [Environment]::NewLine)); [Console]::Out.Flush() }
        else { Write-Host -NoNewline $s }
    }
    function Limit-H7([string]$s, [int]$n) {
        if ($n -lt 8) { $n = 8 }
        if ($s.Length -le $n) { return $s }
        $keep = $n - 3
        $head = [Math]::Floor($keep / 2)
        return $s.Substring(0, $head) + '...' + $s.Substring($s.Length - ($keep - $head))
    }

    function Write-H7Header([string]$what, [string]$sub) {
        Out-H7 ''
        if ($ui.Tty) {
            Out-H7 ('  ' + (Paint 'H7' accent -Bold) + '  ' + (Paint $what text))
            if ($sub) { Out-H7 ('  ' + (Paint $sub dim)) }
            Out-H7 ''
        } else {
            $line = "H7 $what"
            if ($sub) { $line += " ($sub)" }
            Out-H7 $line
        }
    }

    # One line per step. Off a console: number, name, one status word, what
    # it did. On one, as h7 update shows a step: a spinner while it runs (it
    # moves with each progress line), then a check, a cross, a warning or a
    # dash, the name and what it did.
    function Format-H7Step([string]$status, [string]$detail) {
        $num = "$($ui.Step)/$($ui.Total)"
        if (-not $ui.Tty) {
            return ('[{0}] {1} {2} {3}' -f $num, $ui.Label.PadRight(8), $status.PadRight(4), $detail).TrimEnd()
        }
        # One column short of the width: a line that fills it wraps in some consoles.
        $room = $ui.Width - 2 - 2 - 10 - 1
        $d = Limit-H7 $detail $room
        $mark = switch ($status) {
            'ok' { Paint $marks.ok ok } 'fail' { Paint $marks.fail err } 'warn' { Paint $marks.warn warn }
            'skip' { Paint $marks.skip dim }
            default { $ui.Spin++; Paint $marks.spin[$ui.Spin % $marks.spin.Count] accent }
        }
        $dcol = if ($status -eq 'fail') { 'err' } elseif ($status -eq '' -or $status -eq 'skip') { 'dim' } else { 'body' }
        return '  ' + $mark + ' ' + (Paint $ui.Label.PadRight(10) text) + (Paint $d $dcol)
    }
    function Start-H7Step([string]$label, [string]$detail) {
        $ui.Step++
        $ui.Label = $label
        $ui.Open = $true
        if ($ui.Tty) { Write-H7Raw ("`r" + (Format-H7Step '' $detail) + "$e[K") }
    }
    function Update-H7Step([string]$detail) {
        if ($ui.Tty -and $ui.Open) { Write-H7Raw ("`r" + (Format-H7Step '' $detail) + "$e[K") }
    }
    function Complete-H7Step([string]$status, [string]$detail) {
        $line = Format-H7Step $status $detail
        if ($ui.Tty) { Out-H7 ("`r" + $line + "$e[K") } else { Out-H7 $line }
        $ui.Open = $false
    }
    function Write-H7Note([string]$s, [string]$c = 'dim') {
        foreach ($l in (Split-H7Text $s ($ui.Width - 19))) {
            if ($ui.Tty) { Out-H7 ('                 ' + (Paint $l $c)) } else { Out-H7 "      $l" }
        }
    }
    function Split-H7Text([string]$s, [int]$n) {
        $lines = @()
        $cur = ''
        foreach ($w in ($s -split ' ')) {
            # A word longer than a line (a path) loses its middle.
            if ($w.Length -gt $n) { $w = Limit-H7 $w $n }
            if ($cur -and ($cur.Length + 1 + $w.Length) -gt $n) { $lines += $cur; $cur = $w }
            elseif ($cur) { $cur += " $w" } else { $cur = $w }
        }
        if ($cur) { $lines += $cur }
        return $lines
    }

    # A box of rows (@(label, value)); plain lines off a terminal.
    function Write-H7Box([string]$title, $rows) {
        Out-H7 ''
        if (-not $ui.Tty) {
            Out-H7 $title
            foreach ($r in $rows) {
                if ($null -eq $r) { continue }
                Out-H7 ('  {0} {1}' -f $r[0].PadRight(11), $r[1]).TrimEnd()
            }
            return
        }
        $inner = $ui.Width - 6
        $h = [string][char]0x2500; $v = [string][char]0x2502
        $tl = [string][char]0x256D; $tr = [string][char]0x256E; $bl = [string][char]0x2570; $br = [string][char]0x256F
        $edge = { param($s) (Paint $s faint) }
        Out-H7 ('  ' + (& $edge ($tl + ($h * ($inner + 2)) + $tr)))
        $pad = { param($plain, $painted) '  ' + (& $edge $v) + ' ' + $painted + (' ' * [Math]::Max(0, $inner - $plain.Length)) + ' ' + (& $edge $v) }
        Out-H7 (& $pad $title (Paint $title accent -Bold))
        Out-H7 (& $pad '' '')
        foreach ($r in $rows) {
            if ($null -eq $r) { Out-H7 (& $pad '' ''); continue }
            $label = $r[0].PadRight(12)
            $first = $true
            foreach ($l in (Split-H7Text $r[1] ($inner - 12))) {
                $lab = if ($first) { $label } else { ' ' * 12 }
                $first = $false
                Out-H7 (& $pad ($lab + $l) ((Paint $lab dim) + (Paint $l text)))
            }
        }
        Out-H7 ('  ' + (& $edge ($bl + ($h * ($inner + 2)) + $br)))
    }

    function Read-H7Answer([string]$prompt, [string]$default, [string]$shown = '') {
        if (-not $shown) { $shown = $default }
        if ($ui.Color) { Write-H7Raw ('  ' + (Paint $prompt text) + ' ' + (Paint "[$shown]" dim) + ' ') }
        else { Write-H7Raw "  $prompt [$shown] " }
        $a = Read-Host
        if ($null -eq $a) { $a = '' }
        $a = $a.Trim()
        if (-not $a) { return $default }
        return $a
    }

    function Write-H7Usage {
        $u = $scriptUrl
        if (-not $ui.Tty) {
            Out-H7 @"
Installs H7 (https://github.com/$repo).

  irm $u | iex
  & ([scriptblock]::Create((irm $u))) [options]

  -Yes            Ask nothing: take the defaults and the options given
  -Channel NAME   stable (the latest release; the default), or nightly
                  (a build of staging, every night; h7 update then follows it)
  -Version X      Install release X (0.3.0) instead of the latest
  -Dir PATH       Install into PATH (default: `$env:H7_HOME, else ~\.h7)
  -FromSource     Clone the staging branch and build it (needs git, Rust
                  and Node.js with npm, or Bun)
  -NoPath         Leave your PATH alone
  -Uninstall      Stop H7 and remove its folder and its PATH entry
  -Help           Show this

With no console to ask on (in CI, say), it takes the defaults and says so.
Every way needs Python 3.9 or newer: h7 update and plugins use it too.
NO_COLOR turns the colours off.
"@
            return
        }
        Write-H7Header 'installer' 'Installs H7, the agent CLI, on Windows.'
        Out-H7 ('  ' + (Paint 'Usage' accent))
        Out-H7 ('    ' + (Paint "irm $u | iex" text))
        Out-H7 ('    ' + (Paint "& ([scriptblock]::Create((irm $u))) " text) + (Paint '[options]' dim))
        Out-H7 ''
        Out-H7 ('  ' + (Paint 'Options' accent))
        $opts = @(
            @('-Yes', 'Ask nothing: take the defaults and the options given'),
            @('-Channel NAME', 'stable (the latest release; the default) or nightly (a build of staging, every night; h7 update then follows it)'),
            @('-Version X', 'Install release X (0.3.0) instead of the latest'),
            @('-Dir PATH', 'Install into PATH (default: $env:H7_HOME, else ~\.h7)'),
            @('-FromSource', 'Clone the staging branch and build it (needs git, Rust, and Node.js with npm or Bun)'),
            @('-NoPath', 'Leave your PATH alone'),
            @('-Uninstall', 'Stop H7 and remove its folder and its PATH entry'),
            @('-Help', 'Show this')
        )
        foreach ($o in $opts) {
            $first = $true
            foreach ($l in (Split-H7Text $o[1] ($ui.Width - 22))) {
                $name = if ($first) { $o[0] } else { '' }
                $first = $false
                Out-H7 ('    ' + (Paint $name.PadRight(16) text) + (Paint $l body))
            }
        }
        Out-H7 ''
        foreach ($l in (Split-H7Text 'With no console to ask on (in CI, say), it takes the defaults and says so. Every way needs Python 3.9 or newer: h7 update and plugins use it too. NO_COLOR turns the colours off.' ($ui.Width - 4))) {
            Out-H7 ('  ' + (Paint $l dim))
        }
        Out-H7 ''
    }

    # --- Helpers ------------------------------------------------------------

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

    function Format-H7Size([double]$bytes) {
        if ($bytes -ge 1MB) { return ($bytes / 1MB).ToString('0.0', $inv) + ' MB' }
        if ($bytes -ge 1KB) { return ($bytes / 1KB).ToString('0', $inv) + ' KB' }
        return "$bytes B"
    }

    # Downloads Url to OutFile; with a label, shows how far it is.
    function Get-H7Download([string]$Url, [string]$OutFile, [string]$Label = '') {
        $req = [Net.HttpWebRequest]::Create($Url)
        $req.UserAgent = 'h7-install'
        $req.Timeout = 30000
        $res = $req.GetResponse()
        try {
            $total = $res.ContentLength
            $in = $res.GetResponseStream()
            $out = [IO.File]::Create($OutFile)
            try {
                $buf = New-Object byte[] 65536
                $got = 0
                $tick = [Diagnostics.Stopwatch]::StartNew()
                while (($n = $in.Read($buf, 0, $buf.Length)) -gt 0) {
                    $out.Write($buf, 0, $n)
                    $got += $n
                    if ($Label -and $tick.ElapsedMilliseconds -ge 100) {
                        $tick.Restart()
                        if ($total -gt 0) {
                            $pct = [Math]::Floor(100 * $got / $total)
                            Update-H7Step ("$Label  $pct%  " + (Format-H7Size $got) + ' of ' + (Format-H7Size $total))
                        } else {
                            Update-H7Step ("$Label  " + (Format-H7Size $got))
                        }
                    }
                }
                return $got
            } finally { $out.Dispose(); $in.Dispose() }
        } finally { $res.Close() }
    }

    function Get-H7Sha256([string]$path) {
        # .NET, not Get-FileHash: its module may not load when PowerShell 7
        # started this Windows PowerShell.
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($path)
        try { return (($sha.ComputeHash($stream) | ForEach-Object { $_.ToString('x2') }) -join '') }
        finally { $stream.Dispose(); $sha.Dispose() }
    }

    # The user's Path, as written: %VARS% unexpanded, and its type.
    function Get-H7UserPath {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
        if (-not $key) { return @('', [Microsoft.Win32.RegistryValueKind]::ExpandString) }
        try {
            $value = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
            if ($null -ne $key.GetValue('Path')) { $kind = $key.GetValueKind('Path') }
            return @([string]$value, $kind)
        } finally { $key.Close() }
    }

    # A folder's path with its long names: C:\Users\RUNNER~1 is
    # C:\Users\runneradmin. Listing a folder gives the long name of an entry
    # found by either name. A path that does not exist stays as it is.
    $longPaths = @{}
    function Get-H7LongPath([string]$p) {
        try { $p = [IO.Path]::GetFullPath($p).TrimEnd('\') } catch { return $p }
        if ($p -notlike '*~*') { return $p }
        if ($longPaths.ContainsKey($p)) { return $longPaths[$p] }
        $longPaths[$p] = Get-H7LongPathOf $p
        return $longPaths[$p]
    }
    function Get-H7LongPathOf([string]$p) {
        $parts = $p.Split('\')
        $cur = $parts[0] + '\'
        foreach ($part in ($parts | Select-Object -Skip 1)) {
            if (-not $part) { continue }
            $found = Get-ChildItem -LiteralPath $cur -Force -Filter $part -ErrorAction SilentlyContinue | Select-Object -First 1
            if (-not $found) { return $p }
            $cur = Join-Path $cur $found.Name
        }
        return $cur.TrimEnd('\')
    }

    function Test-H7SameDir([string]$a, [string]$b) {
        $a = [Environment]::ExpandEnvironmentVariables($a.Trim().Trim('"')).TrimEnd('\', '/')
        if (-not $a -or -not $b) { return $false }
        if ($a -eq $b.TrimEnd('\')) { return $true }
        return (Get-H7LongPath $a) -eq (Get-H7LongPath $b)
    }

    # The h7 a shell runs with this PATH: the first folder that has it, with
    # each of PATHEXT's extensions.
    function Find-H7OnPath([string]$path) {
        $exts = @(("$env:PATHEXT" -split ';') | Where-Object { $_ })
        if (-not $exts) { $exts = @('.COM', '.EXE', '.BAT', '.CMD') }
        foreach ($folder in ($path -split ';')) {
            $folder = [Environment]::ExpandEnvironmentVariables($folder.Trim().Trim('"'))
            if (-not $folder) { continue }
            foreach ($x in $exts) {
                $f = Join-Path $folder "h7$x"
                if (Test-Path -LiteralPath $f -PathType Leaf) { return $f }
            }
        }
        return $null
    }

    # The PATH a terminal started from now on gets: the machine's, then the user's.
    function Get-H7NewTerminalPath {
        $m = [Environment]::GetEnvironmentVariable('Path', 'Machine')
        $u = (Get-H7UserPath)[0]
        return (@($m, $u) | Where-Object { $_ }) -join ';'
    }

    # What to do so other terminals find h7, for the program this runs in:
    # one that started before the PATH changed keeps its old PATH.
    function Get-H7TerminalHint {
        if ($env:TERM_PROGRAM -eq 'vscode') { return 'VS Code keeps the PATH it started with: quit VS Code (every window) and start it again' }
        if ($env:WT_SESSION) { return 'open a new Windows Terminal tab' }
        return 'open a new terminal window; programs started before now (VS Code, launchers) need a restart'
    }

    function Get-H7Home {
        param([string]$given)
        $default = if ($env:H7_HOME) { $env:H7_HOME } else { Join-Path $env:USERPROFILE '.h7' }
        $h = $given
        if (-not $h -and $ui.Ask) { $h = Read-H7Answer 'Install folder' $default }
        if (-not $h) { $h = $default }
        return $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($h).TrimEnd('\')
    }

    # Runs Python with the arguments; its lines, and its exit code last.
    function Invoke-H7Python($py, [string[]]$arguments) {
        $ErrorActionPreference = 'Continue'
        $lines = @(& $py.Exe @($py.Pre + $arguments) 2>&1 | ForEach-Object { "$_" })
        return @{ Code = $LASTEXITCODE; Lines = $lines }
    }

    # --- Uninstall ------------------------------------------------------------

    function Uninstall-H7 {
        $target = if ($Dir) { $Dir } elseif ($env:H7_HOME) { $env:H7_HOME } else { Join-Path $env:USERPROFILE '.h7' }
        $target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($target).TrimEnd('\')
        $bin = Join-Path $target 'bin'
        Write-H7Header 'uninstaller' $target
        if (-not (Test-Path -LiteralPath $target)) {
            throw "there is no H7 in $target. Pass -Dir with the folder it is in."
        }
        $isHome = (Test-Path -LiteralPath (Join-Path $target 'install.json')) -or
            (Test-Path -LiteralPath (Join-Path $bin 'h7.cmd')) -or (Test-Path -LiteralPath (Join-Path $target 'versions'))
        $root = [IO.Path]::GetPathRoot($target).TrimEnd('\')
        if (-not $isHome -or $target -eq $root -or $target -eq $env:USERPROFILE.TrimEnd('\')) {
            throw "$target does not look like an H7 folder (no install.json, bin\h7.cmd or versions), so nothing was removed."
        }
        if (-not $Yes) {
            if (-not $ui.Ask) { throw 'removing H7 needs a yes: run it again with -Yes, or in a console' }
            $a = Read-H7Answer "Remove $target and everything in it (chats, settings, plugins)?" 'n' 'y/N'
            Out-H7 ''
            if ($a -notmatch '^(y|yes)$') { Out-H7 '  Nothing was removed.'; return }
        }
        $ui.Total = 3

        Start-H7Step 'stop' 'stopping h7-server'
        $current = $null
        try { $current = (Get-Content -LiteralPath (Join-Path $target 'current') -ErrorAction Stop | Select-Object -First 1).Trim() } catch { }
        $exe = if ($current) { Join-Path $target "versions\$current\h7.exe" } else { $null }
        if ($exe -and (Test-Path -LiteralPath $exe)) {
            $old = $env:H7_HOME
            $env:H7_HOME = $target
            $stopped = $true
            try {
                $ErrorActionPreference = 'Continue'
                & $exe stop *> $null
            } catch { $stopped = $false } finally { $ErrorActionPreference = 'Stop'; $env:H7_HOME = $old }
            if ($stopped) { Complete-H7Step ok 'h7-server is not running' }
            else { Complete-H7Step warn 'h7 stop did not run; removing it anyway' }
        } else {
            Complete-H7Step skip 'no installed h7 to stop it with'
        }

        Start-H7Step 'remove' $target
        $removed = $false
        for ($i = 0; $i -lt 10 -and -not $removed; $i++) {
            try { Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction Stop; $removed = $true }
            catch { Start-Sleep -Milliseconds 300 }
        }
        if (-not $removed) {
            Complete-H7Step fail $target
            throw "cannot remove $target`: a program holds a file in it. Close every H7 window (and h7-server), then run this again."
        }
        Complete-H7Step ok "removed $target"

        Start-H7Step 'path' 'your user PATH'
        $pathValue, $kind = Get-H7UserPath
        $parts = @("$pathValue".Split(';') | Where-Object { $_ })
        $keep = @($parts | Where-Object { -not (Test-H7SameDir $_ $bin) })
        if ($keep.Count -eq $parts.Count) {
            Complete-H7Step skip "$bin was not on it"
        } else {
            $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
            try { $key.SetValue('Path', ($keep -join ';'), $kind) } finally { $key.Close() }
            # Setting a variable for the user tells Windows, so new terminals
            # get the new PATH; this one is set and removed again.
            [Environment]::SetEnvironmentVariable('H7_INSTALL_PATH_CHANGED', '1', 'User')
            [Environment]::SetEnvironmentVariable('H7_INSTALL_PATH_CHANGED', $null, 'User')
            Complete-H7Step ok "removed $bin"
        }
        $env:Path = (@($env:Path.Split(';') | Where-Object { $_ -and -not (Test-H7SameDir $_ $bin) })) -join ';'
        Write-H7Box 'H7 is uninstalled' @(
            , @('removed', $target)
            , @('reinstall', 'run the install command again:')
        )
        Out-H7 ('  ' + (Paint "irm $scriptUrl | iex" text))
        Out-H7 ''
    }

    # --- Install ------------------------------------------------------------

    function Install-H7 {
        if ($Help) { Write-H7Usage; return }
        if ($Uninstall) { Uninstall-H7; return }
        $fromSrc = [bool]$FromSource
        $ver = $Version -replace '^v', ''
        # PowerShell matches -Channel case-blind; h7up takes it in lowercase.
        $chan = $Channel.ToLowerInvariant()
        switch ($chan) {
            '' { }
            'stable' { }
            'nightly' { }
            'source' { $fromSrc = $true }
            default { throw "unknown channel $chan. Use -Channel stable or -Channel nightly." }
        }
        if ($fromSrc -and $ver) { throw '-Version picks a release; it does not go with -FromSource' }
        if ($chan -eq 'nightly' -and $ver) { throw '-Version picks a release; it does not go with -Channel nightly' }

        $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
        # An x64 PowerShell on an Arm PC says AMD64 here, and gets the x64
        # build, which Windows runs under emulation.
        $target = switch ($arch) {
            'AMD64' { 'x86_64-pc-windows-msvc' }
            'ARM64' { 'aarch64-pc-windows-msvc' }
            default { $null }
        }
        $platform = switch ($arch) { 'AMD64' { 'Windows x86-64' } 'ARM64' { 'Windows Arm64' } default { "Windows $arch" } }
        Write-H7Header 'installer' $platform
        if (-not $Yes -and -not $ui.Ask) {
            Out-H7 'note: no console to ask on, so taking the defaults (see -Help for the options)'
        }

        # --- Questions ---
        if (-not $fromSrc -and -not $chan -and -not $ver -and $ui.Ask) {
            $c = { param($n, $name, $what) '    ' + (Paint $n accent) + '  ' + (Paint $name.PadRight(9) text) + (Paint $what dim) }
            Out-H7 ('  ' + (Paint 'How do you want to install H7?' text))
            Out-H7 (& $c '1' 'stable' 'the latest release (recommended)')
            Out-H7 (& $c '2' 'nightly' 'a build of staging, every night; may be broken')
            Out-H7 (& $c '3' 'source' 'clone staging and build it; needs git, Rust, Node.js')
            while ($true) {
                $answer = Read-H7Answer 'Choice' '1'
                if ($answer -eq '1' -or $answer -eq 'stable') { break }
                if ($answer -eq '2' -or $answer -eq 'nightly') { $chan = 'nightly'; break }
                if ($answer -eq '3' -or $answer -eq 'source') { $fromSrc = $true; break }
                Out-H7 ('  ' + (Paint 'Choose 1, 2 or 3.' warn))
            }
        }
        if (-not $chan) { $chan = 'stable' }
        if ($fromSrc) { $chan = 'source' }
        $home7 = Get-H7Home $Dir
        $bin = Join-Path $home7 'bin'
        $startPath = $env:Path

        $addPath = $false
        $there = @(("$((Get-H7UserPath)[0])").Split(';') | Where-Object { Test-H7SameDir $_ $bin }).Count -gt 0
        if (-not $NoPath) {
            if ($there -or -not $ui.Ask) { $addPath = $true }
            else {
                $answer = Read-H7Answer "Add $bin to your PATH?" 'y' 'Y/n'
                $addPath = $answer -match '^(y|yes)$'
            }
        }
        if ($ui.Ask) { Out-H7 '' }

        $py = Find-H7Python
        if (-not $py) {
            throw 'H7 needs Python 3.9 or newer (for this install, h7 update and plugins), and none was found (tried py -3, python and python3). Install it from https://www.python.org/downloads/ (or: winget install Python.Python.3.12), open a new PowerShell and run this again.'
        }
        $env:PYTHONDONTWRITEBYTECODE = '1'
        $warnings = @()
        $pathLine = ''

        $tmp = Join-Path ([IO.Path]::GetTempPath()) ('h7-install-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        New-Item -ItemType Directory -Path $tmp | Out-Null
        try {
            if ($fromSrc) {
                $ui.Total = 5
                Start-H7Step 'tools' 'git, Rust and Node.js'
                $missing = @()
                if (-not (Get-Command git -ErrorAction SilentlyContinue)) { $missing += 'git (https://git-scm.com)' }
                if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { $missing += 'Rust 1.95 or newer (cargo; https://rustup.rs)' }
                $bun = Get-Command bun -ErrorAction SilentlyContinue
                $node = (Get-Command node -ErrorAction SilentlyContinue) -and (Get-Command npm -ErrorAction SilentlyContinue)
                if (-not $bun -and -not $node) { $missing += 'Node.js with npm (https://nodejs.org) or Bun' }
                if ($missing.Count -gt 0) {
                    Complete-H7Step fail ('missing: ' + ($missing -join ', '))
                    throw ('building H7 needs what is missing here: ' + ($missing -join ', ') + '. Install it and run this again, or install a release instead.')
                }
                $js = if ($bun) { 'Bun' } else { 'Node.js' }
                Complete-H7Step ok "git, cargo, $js"

                $src = Join-Path $home7 'src'
                Start-H7Step 'clone' "$cloneUrl ($branch)"
                if (-not (Test-Path (Join-Path $src '.git'))) {
                    New-Item -ItemType Directory -Force -Path $home7 | Out-Null
                    $env:GIT_TERMINAL_PROMPT = '0'
                    $ErrorActionPreference = 'Continue'
                    $gitOut = @(& git clone --quiet --branch $branch $cloneUrl $src 2>&1 | ForEach-Object { "$_" })
                    $code = $LASTEXITCODE
                    $ErrorActionPreference = 'Stop'
                    if ($code -ne 0) {
                        Complete-H7Step fail $cloneUrl
                        throw ("git clone failed: " + ($gitOut -join ' ') + ' Check your connection and try again.')
                    }
                    Complete-H7Step ok $src
                } else {
                    Complete-H7Step skip "$src is there; install.py brings it up to date"
                }

                Start-H7Step 'build' 'cargo and the web UI; this takes a few minutes'
                if ($ui.Tty) { Out-H7 '' }
                $ui.Open = $false
                # A copy of install.py, run from outside the clone, brings the
                # clone up to date (fast-forward only) before it builds.
                Copy-Item (Join-Path $src 'install.py') (Join-Path $tmp 'install.py')
                $ErrorActionPreference = 'Continue'
                $yesFlag = if ($addPath) { '--yes' } else { '--no-path' }
                & $py.Exe @($py.Pre + @((Join-Path $tmp 'install.py'), '--home', $home7, $yesFlag))
                $code = $LASTEXITCODE
                $ErrorActionPreference = 'Stop'
                if ($code -ne 0) {
                    Complete-H7Step fail 'install.py failed'
                    throw 'the build failed (its output is above). Fix what it names and run this again.'
                }
                Complete-H7Step ok "built and installed in $home7"
                $ver = 'from source'
                try { $ver = (Get-Content -LiteralPath (Join-Path $home7 'current') | Select-Object -First 1).Trim() } catch { }
            } else {
                $ui.Total = 7
                if (-not $target) {
                    throw "there is no release build of H7 for Windows $arch (builds: Windows x86-64 and Arm64). Build it from source instead: -FromSource"
                }
                try {
                    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
                } catch { }
                $sums = Join-Path $tmp 'SHA256SUMS'

                # 1. Which release.
                Start-H7Step 'release' "asking GitHub for the $chan release"
                if ($chan -eq 'nightly') {
                    # The rolling release `nightly`: its SHA256SUMS names this
                    # target's archive, and so its version. No API call.
                    $base = "$download/nightly"
                    try { Get-H7Download "$base/SHA256SUMS" $sums | Out-Null }
                    catch {
                        Complete-H7Step fail 'no nightly build'
                        throw "cannot download $base/SHA256SUMS. Is a nightly build published? See https://github.com/$repo/releases/tag/nightly"
                    }
                    $name = $null
                    $suffix = "-$target.zip"
                    foreach ($line in Get-Content $sums) {
                        if ($line -match '^[0-9a-fA-F]{64}\s+\*?(.+?)\s*$') {
                            $n = $Matches[1]
                            if ($n.StartsWith('h7-') -and -not $n.StartsWith('h7-server-') -and $n.EndsWith($suffix) -and $n.Length -gt $suffix.Length + 3) { $name = $n; break }
                        }
                    }
                    if (-not $name) { Complete-H7Step fail "no build for $target"; throw "the nightly build has no archive for $target. Try -Channel stable." }
                    $ver = $name.Substring(3, $name.Length - 3 - $suffix.Length)
                    $release = 'the nightly build'
                    Complete-H7Step ok "$ver (nightly)"
                } else {
                    $latestNote = ''
                    if (-not $ver) {
                        try {
                            $latest = Invoke-RestMethod -Uri "$api/releases/latest" -UseBasicParsing -Headers @{ 'User-Agent' = 'h7-install' }
                        } catch {
                            Complete-H7Step fail 'GitHub did not answer'
                            throw "cannot ask $api for the latest release (offline, or GitHub's limit of 60 requests an hour is used up). Try again later, or pass -Version X."
                        }
                        if (-not $latest.tag_name) { Complete-H7Step fail 'no release named'; throw "$api/releases/latest named no release" }
                        $ver = ([string]$latest.tag_name) -replace '^v', ''
                        $latestNote = ', the latest'
                    }
                    $name = "h7-$ver-$target.zip"
                    $base = "$download/v$ver"
                    $release = "release v$ver"
                    try { Get-H7Download "$base/SHA256SUMS" $sums | Out-Null }
                    catch {
                        Complete-H7Step fail "no release v$ver"
                        throw "cannot download $base/SHA256SUMS. Is there a release v${ver}? See https://github.com/$repo/releases"
                    }
                    Complete-H7Step ok "v$ver (stable$latestNote)"
                }
                $expected = $null
                foreach ($line in Get-Content $sums) {
                    if ($line -match '^([0-9a-fA-F]{64})\s+\*?(.+?)\s*$' -and $Matches[2] -eq $name) { $expected = $Matches[1].ToLower(); break }
                }
                if (-not $expected) { throw "$release has no build for $target (SHA256SUMS does not list $name)" }

                # 2. Download.
                Start-H7Step 'download' $name
                $archive = Join-Path $tmp $name
                try { $size = Get-H7Download "$base/$name" $archive $name }
                catch {
                    Complete-H7Step fail $name
                    throw "cannot download $base/$name ($($_.Exception.Message)). Check your connection and try again."
                }
                Complete-H7Step ok ("$name" + $dot + (Format-H7Size $size))

                # 3. Verify.
                Start-H7Step 'verify' 'SHA-256'
                $got = Get-H7Sha256 $archive
                if ($got -ne $expected) {
                    Complete-H7Step fail 'SHA-256 does not match'
                    throw ("SHA-256 MISMATCH: $name is not the file $release lists.`n" +
                        "  downloaded: $got`n  SHA256SUMS: $expected`n" +
                        "Nothing was installed. Try again later; if it happens again, report it at https://github.com/$repo/issues")
                }
                Complete-H7Step ok ('checked its SHA-256 ' + $got.Substring(0, 12))

                # 4. Unpack the updater; it installs the archive, so a release
                # install is recorded exactly as h7 update records one.
                Start-H7Step 'unpack' 'the updater (h7up)'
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
                    Complete-H7Step fail 'no h7up in the archive'
                    throw "$name holds no h7up (the updater), so it cannot be installed this way. Install a newer -Version, or build from source: -FromSource"
                }
                $r = Invoke-H7Python $py @('-I', '-B', $h7up, 'install-archive', '--help')
                if ($r.Code -ne 0) {
                    Complete-H7Step fail 'its updater is too old'
                    throw "h7 $ver is older than this installer: its updater cannot install a release. Install a newer -Version, or build from source: -FromSource"
                }
                Complete-H7Step ok 'h7up'

                # 5. Install.
                Start-H7Step 'install' $home7
                $pathFlag = if ($addPath) { '--path' } else { '--no-path' }
                $r = Invoke-H7Python $py @('-I', '-B', $h7up, 'install-archive', $archive, '--sums', $sums, '--home', $home7, '--channel', $chan, $pathFlag)
                if ($r.Code -ne 0) {
                    Complete-H7Step fail $home7
                    foreach ($l in $r.Lines) { Write-H7Note $l err }
                    # The updater ends its error line with the code (: h7/update_failed).
                    # The sentence here reads better without it; the code is shown above.
                    $why = @($r.Lines | Where-Object { $_ -like 'error:*' } | ForEach-Object { $_ -replace ':\s*h7/\w+$', '' }) -join ' '
                    if (-not $why) { $why = 'the updater failed (its output is above)' }
                    if ($why -notmatch '\.$') { $why += '.' }
                    throw (($why -replace '^error:\s*', '') + ' Nothing else was changed.')
                }
                $plugins = @($r.Lines | Where-Object { $_ -like 'default plugins: installed*' }).Count
                $again = @($r.Lines | Where-Object { $_ -match 'installed already' }).Count -gt 0
                $what = if ($again) { "$ver was installed already" } else { "installed h7 $ver" }
                if ($plugins) { $what += "$dot$plugins default plugins" }
                Complete-H7Step ok $what
                $warnings = @($r.Lines | Where-Object { $_ -like 'warning:*' -and $_ -notmatch 'comes first on your PATH' })
                foreach ($w in $warnings) { Write-H7Note $w warn }
                $pathLine = @($r.Lines | Where-Object { $_ -match 'PATH' -and $_ -notlike 'warning:*' }) -join ' '
            }
        } finally {
            Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
        }

        # 6. PATH (h7up or install.py wrote it; this says what it did).
        Start-H7Step 'path' 'your user PATH'
        $pathState = ''
        if (-not $addPath) {
            Complete-H7Step skip 'left your PATH alone'
            $pathState = "left alone; run $bin\h7.cmd"
        } else {
            $onUser = @(("$((Get-H7UserPath)[0])").Split(';') | Where-Object { Test-H7SameDir $_ $bin }).Count -gt 0
            if (-not $onUser) {
                Complete-H7Step fail "$bin is not on your user PATH"
                if ($pathLine) { Write-H7Note $pathLine err }
                $pathState = "not on your PATH; run $bin\h7.cmd"
            } elseif (-not $there) {
                Complete-H7Step ok "added $bin"
                $pathState = 'added to your user PATH'
            } else {
                Complete-H7Step ok "$bin is on it already"
                $pathState = 'on your user PATH'
            }
            # This PowerShell too, not only new terminals: first, so an older h7
            # further on cannot shadow it here.
            $rest = @($env:Path.Split(';') | Where-Object { $_ -and -not (Test-H7SameDir $_ $bin) })
            $env:Path = (@($bin) + $rest) -join ';'
        }

        # 7. Check h7 resolves, here and in a new terminal.
        Start-H7Step 'check' 'which h7 runs'
        $launcher = Join-Path $bin 'h7.cmd'
        $hint = ''
        $checkOk = $true
        if (-not (Test-Path -LiteralPath $launcher)) {
            Complete-H7Step fail "$launcher is missing"
            throw "the install left no launcher in $bin. Run this again; if it happens again, report it at https://github.com/$repo/issues"
        }
        if (-not $addPath) {
            Complete-H7Step skip "not on your PATH; run $launcher"
        } else {
            $here = Get-Command h7 -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
            $fresh = Find-H7OnPath (Get-H7NewTerminalPath)
            $hereOk = $here -and (Test-H7SameDir (Split-Path $here.Source) $bin)
            $freshOk = $fresh -and (Test-H7SameDir (Split-Path $fresh) $bin)
            $hadIt = @($startPath.Split(';') | Where-Object { Test-H7SameDir $_ $bin }).Count -gt 0
            if ($freshOk -and -not $hadIt) { $hint = Get-H7TerminalHint }
            if ($hereOk -and $freshOk) {
                Complete-H7Step ok "h7 runs $launcher"
                if ($hint) { Write-H7Note "h7 runs in this PowerShell now. Other terminals: $hint." }
                else { Write-H7Note 'h7 runs in this PowerShell now, and in new terminals' }
            } elseif ($hereOk) {
                $checkOk = $false
                Complete-H7Step warn "a new terminal runs $fresh"
                Write-H7Note "h7 runs in this PowerShell now. A new terminal runs $fresh first: delete it, or move $bin before $(Split-Path $fresh) in your PATH." warn
            } else {
                $checkOk = $false
                Complete-H7Step warn "h7 does not resolve to $bin"
                Write-H7Note "Run $launcher, or open a new terminal and try h7 again." warn
            }
        }

        $title = if ($checkOk) { "H7 $ver is installed" } else { "H7 $ver is installed, with a warning above" }
        $rows = @(
            , @('folder', $home7)
            , @('version', "$ver$dot$chan")
            , @('PATH', $pathState)
        )
        if ($hint) { $rows += , @('terminals', $hint) }
        # H7 runs an agent CLI it does not install: say which are there, or how to get one.
        $agents = @('claude', 'codex', 'gemini', 'opencode' | Where-Object { Get-Command $_ -ErrorAction SilentlyContinue })
        if ($agents.Count -gt 0) { $rows += , @('agents', (($agents -join ', ') + ' (sign in to one once in its own terminal)')) }
        else { $rows += , @('agents', 'none found. Install Claude Code: npm install -g @anthropic-ai/claude-code, then run claude once to sign in') }
        $rows += , $null
        if ($addPath) { $rows += , @('h7', 'start H7 (it needs an agent CLI such as Claude Code, signed in)') }
        else { $rows += , @('start', "$launcher (it needs an agent CLI such as Claude Code, signed in)") }
        $rows += , @('h7 update', 'update it, on the same channel')
        $rows += , @('uninstall', 'run this installer with -Uninstall')
        Write-H7Box $title $rows
        if ($ui.Tty) {
            Out-H7 ''
            $took = [Math]::Round($ui.Clock.Elapsed.TotalSeconds, 1).ToString('0.0', $inv)
            Out-H7 ('  ' + (Paint "Done in ${took}s" dim))
        }
        Out-H7 ''
    }

    try {
        Install-H7
    } catch {
        if ($ui.Open) { Complete-H7Step fail '' }
        $msg = $_.Exception.Message
        Out-H7 ''
        if ($ui.Tty) {
            Out-H7 ('  ' + (Paint $marks.fail err) + ' ' + (Paint 'Error' err -Bold))
            foreach ($l in ($msg -split "`n")) {
                foreach ($w in (Split-H7Text $l ($ui.Width - 6))) {
                    Out-H7 ('    ' + (Paint $w text))
                }
            }
            Out-H7 ''
        } else {
            Out-H7 ('error: ' + $msg)
        }
        Set-Variable -Name h7Failed -Value $true -Scope 1
    }
} | Out-Null
# Run as a file, say how it went. Through iex, never exit: that would close
# the window it runs in.
if ($PSCommandPath -and $h7Failed) { exit 1 }
