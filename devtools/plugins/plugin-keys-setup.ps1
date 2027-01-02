<#
.SYNOPSIS
  Sets up plugin signing for hkfe/h7 (docs/contributing/releasing.md, "Plugin signing").

.DESCRIPTION
  Run it once, on the maintainer's own PC, from a clone of hkfe/h7. It:

    1. makes the offline release key (official builds) in -KeyDir, outside
       any repo, readable by you only;
    2. makes the registry CI key (community and verified builds, and the
       index), stores it as the PLUGINS_CI_KEY secret of the
       plugins-publish environment, its id as that environment's
       PLUGINS_CI_KEY_ID variable, then deletes the local copy;
    3. makes sure the plugins-publish environment exists, deploys from
       staging only and, unless -NoReviewer, needs the repo owner's
       approval, as the release environment does;
    4. writes both PUBLIC [[key]] entries into
       server/plugins/host/src/packages/keys.toml, commits, pushes and opens (or
       updates) the pull request.

  Private keys are never printed, logged or put on a command line: the
  CI key reaches gh on stdin. Run it again after a failure: it reuses the
  keys it already made.

  -Countersign is the step after a release: it signs the official builds
  the last Plugins publish run left waiting, with the release key, and
  opens the pull request that adds them to plugins/signatures.toml.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File devtools\plugins\plugin-keys-setup.ps1

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File devtools\plugins\plugin-keys-setup.ps1 -DryRun -KeyDir $env:TEMP\h7-keys-test

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File devtools\plugins\plugin-keys-setup.ps1 -Countersign -H7Server C:\path\to\h7-server.exe
#>
[CmdletBinding()]
param(
    # Where the release key lives. Keep it offline and back it up.
    [string]$KeyDir = (Join-Path $env:USERPROFILE '.h7-release-keys'),
    [string]$ReleaseKeyId = 'release-2027',
    [string]$CiKeyId = 'ci-2027',
    [string]$Repo = 'hkfe/h7',
    # The branch the keys pull request goes to when run from it.
    [string]$Base = 'v2',
    [string]$Environment = 'plugins-publish',
    # The environment needs no approval (every publish run, the daily one
    # too, otherwise waits for you twice: its key and sign jobs).
    [switch]$NoReviewer,
    # Write keys.toml but do not commit, push or open a pull request.
    [switch]$NoPr,
    # No gh writes, no commit, no push: keys.toml is written next to the
    # keys as keys.toml.preview, and the CI key is kept.
    [switch]$DryRun,
    [switch]$Countersign,
    # h7-server built from the same staging commit as the publish run
    # (the 0.5.0 release's h7-server after Tag release).
    [string]$H7Server = 'h7-server',
    # The Plugins publish run to counter-sign; default: the last good one.
    [string]$RunId = ''
)

Set-StrictMode -Version 3.0
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$Sign = Join-Path $PSScriptRoot 'sign_plugin.py'
$KeysToml = Join-Path $Root 'server\plugins\host\src\packages\keys.toml'
$Author = @('-c', 'user.name=hkfe', '-c', 'user.email=186154690+hkfe@users.noreply.github.com')
$Trailer = 'Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>'

function Write-Step([string]$Text) { Write-Host "==> $Text" -ForegroundColor Cyan }
function Write-Skip([string]$Text) { Write-Host "    $Text" -ForegroundColor DarkGray }
function Stop-Setup([string]$Text) { Write-Host "error: $Text" -ForegroundColor Red; exit 1 }

# Runs a native command; stops on a non-zero exit. Returns its stdout.
function Invoke-Native {
    param([string]$Exe, [string[]]$Arguments, [string]$What, $InputText = $null)
    if ($null -ne $InputText) {
        $out = $InputText | & $Exe @Arguments
    } else {
        $out = & $Exe @Arguments
    }
    if ($LASTEXITCODE -ne 0) { Stop-Setup "$What failed (exit $LASTEXITCODE)" }
    return $out
}

# A native command's exit code, its output dropped. (Windows PowerShell
# 5.1 turns redirected stderr into errors, which 'Stop' would throw.)
function Test-Native([string]$Exe, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $null = & $Exe @Arguments 2>&1
    return $LASTEXITCODE -eq 0
}

# A native command's stdout, or nothing when it fails; stderr dropped.
function Get-NativeOutput([string]$Exe, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $out = & $Exe @Arguments 2>$null
    if ($LASTEXITCODE -ne 0) { return '' }
    return "$out".Trim()
}

function Find-Python {
    foreach ($cand in @(@('py', '-3'), @('python'), @('python3'))) {
        if (-not (Get-Command $cand[0] -ErrorAction SilentlyContinue)) { continue }
        $rest = @($cand | Select-Object -Skip 1)
        $v = Get-NativeOutput $cand[0] ($rest + @('-c', 'import sys; print(1 if sys.version_info >= (3, 11) else 0)'))
        if ($v -eq '1') { return , $cand }
    }
    Stop-Setup 'Python 3.11 or newer is needed (py -3, python or python3)'
}

function Invoke-Python([string[]]$Arguments, [string]$What) {
    $rest = @($script:Py | Select-Object -Skip 1)
    return Invoke-Native $script:Py[0] ($rest + $Arguments) $What
}

# The keys.toml entry of a key file: its PUBLIC half only.
function Get-KeyEntry([string]$Id, [string]$File, [string[]]$Tiers, [bool]$Index) {
    # No double quotes in the code: Windows PowerShell 5.1 mangles them on
    # a native command line.
    $code = 'import sys; sys.path.insert(0, sys.argv[1]); import sign_plugin as s; ' +
        'print(s.public_key(s.read_seed(open(sys.argv[2]).read())).hex())'
    $public = "$(Invoke-Python @('-I', '-c', $code, $PSScriptRoot, $File) "reading $Id's public key")".Trim()
    if ($public -notmatch '^[0-9a-f]{64}$') { Stop-Setup "could not read $Id's public key" }
    $lines = @('[[key]]', "id = `"$Id`"", "public = `"$public`"",
        ('tiers = [' + (($Tiers | ForEach-Object { "`"$_`"" }) -join ', ') + ']'))
    if ($Index) { $lines += 'index = true' }
    return ($lines -join "`n")
}

# keygen, unless the key exists. Its stdout is the public entry; dropped,
# Get-KeyEntry reads the same from the file.
function New-Key([string]$Id, [string]$File, [string]$Tiers, [bool]$Index) {
    if (Test-Path -LiteralPath $File) { Write-Skip "$Id exists: $File (kept)"; return }
    $a = @($Sign, 'keygen', '--id', $Id, '--tiers', $Tiers, '--out', $File)
    if ($Index) { $a += '--index' }
    $null = Invoke-Python $a "keygen $Id"
    Write-Skip "made $Id in $File"
}

function Test-InsideRepo([string]$Dir) {
    $d = [IO.Path]::GetFullPath($Dir)
    while ($d) {
        if (Test-Path -LiteralPath (Join-Path $d '.git')) { return $true }
        $parent = Split-Path -Parent $d
        if ($parent -eq $d) { break }
        $d = $parent
    }
    return $false
}

function Protect-KeyDir([string]$Dir) {
    if (-not (Test-Path -LiteralPath $Dir)) { $null = New-Item -ItemType Directory -Path $Dir }
    # Only you: no inherited access, full control for this user.
    if (-not (Test-Native 'icacls' @($Dir, '/inheritance:r', '/grant:r', "$($env:USERNAME):(OI)(CI)F"))) { Write-Host "warning: could not restrict access to $Dir" -ForegroundColor Yellow }
}

function Write-Utf8([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText($Path, $Text, (New-Object Text.UTF8Encoding $false))
}

$script:Py = Find-Python
if (-not (Test-Path -LiteralPath $Sign)) { Stop-Setup "run this from a clone of $Repo ($Sign is missing)" }
foreach ($tool in @('git', 'gh')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { Stop-Setup "$tool is not on PATH" }
}
if (-not (Test-Native 'gh' @('auth', 'status'))) { Stop-Setup 'gh is not signed in: run gh auth login' }
if (Test-InsideRepo $KeyDir) { Stop-Setup "$KeyDir is inside a git repository; pick a folder outside any repo" }

$ReleaseKey = Join-Path $KeyDir "$ReleaseKeyId.key"
$CiKey = Join-Path $KeyDir "$CiKeyId.key"
# The CI key's public entry, kept so a second run works after its key file is deleted.
$CiPublic = Join-Path $KeyDir "$CiKeyId.public.toml"
if ($DryRun) { Write-Host '(dry run: no gh writes, no commit, no push)' -ForegroundColor Yellow }

# --------------------------------------------------------------- countersign
if ($Countersign) {
    if (-not (Test-Path -LiteralPath $ReleaseKey)) { Stop-Setup "no release key at $ReleaseKey" }
    if (-not (Get-Command $H7Server -ErrorAction SilentlyContinue)) {
        Stop-Setup "h7-server not found ($H7Server): pass -H7Server, built from the publish run's commit"
    }
    if (-not $RunId) {
        Write-Step 'Finding the last good Plugins publish run'
        $RunId = "$(Invoke-Native 'gh' @('run', 'list', '-R', $Repo, '--workflow', 'plugins-publish.yml', '--branch', 'staging',
            '--status', 'success', '--limit', '1', '--json', 'databaseId', '--jq', '.[0].databaseId') 'gh run list')".Trim()
        if (-not $RunId) { Stop-Setup 'no successful Plugins publish run on staging yet' }
    }
    $sha = "$(Invoke-Native 'gh' @('run', 'view', $RunId, '-R', $Repo, '--json', 'headSha', '--jq', '.headSha') 'gh run view')".Trim()
    Write-Skip "run $RunId, staging commit $sha"
    $work = Join-Path ([IO.Path]::GetTempPath()) "h7-countersign-$RunId"
    if (Test-Path -LiteralPath $work) { Remove-Item -Recurse -Force -LiteralPath $work }
    $null = New-Item -ItemType Directory -Path $work
    $null = Invoke-Native 'gh' @('run', 'download', $RunId, '-R', $Repo, '-n', 'plugin-index', '-D', (Join-Path $work 'index')) 'downloading the run''s plugin-index artifact'
    $pendingFile = Join-Path $work 'index\pending.json'
    $pending = @()
    # Windows PowerShell 5.1 emits a JSON array as one object: ForEach-Object
    # unrolls it, so each pending build is its own item there too.
    if (Test-Path -LiteralPath $pendingFile) { $pending = @(Get-Content -Raw -LiteralPath $pendingFile | ConvertFrom-Json | ForEach-Object { $_ }) }
    if ($pending.Count -eq 0) { Write-Host 'Nothing waits for counter-signing.'; exit 0 }

    Write-Step "Packing $($pending.Count) official build(s) from $sha"
    $null = Invoke-Native 'git' @('-C', $Root, 'fetch', '-q', 'origin', 'staging') 'git fetch'
    $src = Join-Path $work 'src'
    $null = Invoke-Native 'git' @('-C', $Root, 'worktree', 'add', '-q', '--detach', $src, $sha) 'git worktree add'
    $builds = Join-Path $work 'builds'
    foreach ($p in $pending) {
        $null = Invoke-Native $H7Server @('plugin', 'pack', (Join-Path $src "plugins\$($p.name)"), '--out', $builds) "packing $($p.name)"
    }
    Write-Step 'Counter-signing with the release key'
    $signatures = Join-Path $src 'plugins\signatures.toml'
    Invoke-Python @($Sign, 'countersign', '--pending', $pendingFile, '--builds', $builds,
        '--keys', (Join-Path $src 'server\plugins\host\src\packages\keys.toml'), '--key-id', $ReleaseKeyId,
        '--key-file', $ReleaseKey, '--signatures', $signatures) 'countersign' | ForEach-Object { Write-Skip $_ }
    if ($DryRun -or $NoPr) {
        Write-Host "Signed (not pushed): $signatures"
        exit 0
    }
    $branch = "plugins/countersign-$RunId"
    $null = Invoke-Native 'git' @('-C', $src, 'switch', '-q', '-c', $branch) 'git switch'
    $null = Invoke-Native 'git' @('-C', $src, 'add', 'plugins/signatures.toml') 'git add'
    $msg = "Plugins: counter-sign official builds from run $RunId`n`n$Trailer"
    $null = Invoke-Native 'git' ($Author + @('-C', $src, 'commit', '-q', '-m', $msg)) 'git commit'
    $null = Invoke-Native 'git' @('-C', $src, 'push', '-q', 'origin', "HEAD:refs/heads/$branch") 'git push'
    $body = "Counter-signatures for the official builds Plugins publish run $RunId left waiting. The next run publishes them."
    Invoke-Native 'gh' @('pr', 'create', '-R', $Repo, '--base', 'staging', '--head', $branch,
        '--title', 'Plugins: counter-sign official builds', '--body', $body) 'gh pr create' | ForEach-Object { Write-Host $_ }
    $null = Test-Native 'git' @('-C', $Root, 'worktree', 'remove', '--force', $src)
    exit 0
}

# --------------------------------------------------------------- setup
Write-Step "Keys in $KeyDir"
Protect-KeyDir $KeyDir
New-Key $ReleaseKeyId $ReleaseKey 'official' $false
$releaseEntry = Get-KeyEntry $ReleaseKeyId $ReleaseKey @('official') $false

if (Test-Path -LiteralPath $CiKey) {
    $ciEntry = Get-KeyEntry $CiKeyId $CiKey @('community', 'verified') $true
} elseif (Test-Path -LiteralPath $CiPublic) {
    $ciEntry = (Get-Content -Raw -LiteralPath $CiPublic).Trim()
    Write-Skip "$CiKeyId was made and uploaded before (its key file is gone): using $CiPublic"
} else {
    New-Key $CiKeyId $CiKey 'community,verified' $true
    $ciEntry = Get-KeyEntry $CiKeyId $CiKey @('community', 'verified') $true
}
Write-Utf8 $CiPublic ($ciEntry + "`n")

Write-Step "The $Environment environment"
$ownerId = "$(Invoke-Native 'gh' @('api', "repos/$Repo", '--jq', '.owner.id') 'reading the repo owner')".Trim()
$reviewers = if ($NoReviewer) { '[]' } else { "[{`"type`":`"User`",`"id`":$ownerId}]" }
$envBody = "{`"reviewers`":$reviewers,`"deployment_branch_policy`":{`"protected_branches`":false,`"custom_branch_policies`":true}}"
$exists = Test-Native 'gh' @('api', "repos/$Repo/environments/$Environment")
if ($DryRun) {
    Write-Skip "would PUT repos/$Repo/environments/$Environment $envBody (exists now: $exists)"
} else {
    $null = Invoke-Native 'gh' @('api', '-X', 'PUT', "repos/$Repo/environments/$Environment", '--input', '-') 'creating the environment' $envBody
    Write-Skip ($(if ($exists) { 'updated' } else { 'created' }) + " (reviewers: $(if ($NoReviewer) { 'none' } else { 'repo owner' }))")
}
$policies = @()
if ($exists -or -not $DryRun) {
    $json = (Invoke-Native 'gh' @('api', "repos/$Repo/environments/$Environment/deployment-branch-policies") 'reading branch policies') -join "`n"
    $policies = @(($json | ConvertFrom-Json).branch_policies | ForEach-Object { "$($_.type):$($_.name)" })
}
if ($policies -contains 'branch:staging') {
    Write-Skip 'deploys from staging only (kept)'
} elseif ($DryRun) {
    Write-Skip 'would allow deployments from the staging branch'
} else {
    $null = Invoke-Native 'gh' @('api', '-X', 'POST', "repos/$Repo/environments/$Environment/deployment-branch-policies",
        '-f', 'name=staging', '-f', 'type=branch') 'adding the staging branch policy'
    Write-Skip 'deploys from staging only'
}

Write-Step "The CI key in the $Environment environment"
if (Test-Path -LiteralPath $CiKey) {
    if ($DryRun) {
        Write-Skip "would set secret PLUGINS_CI_KEY from $CiKey (stdin) and delete the file; kept for the dry run"
    } else {
        $seed = (Get-Content -Raw -LiteralPath $CiKey).Trim()
        $null = Invoke-Native 'gh' @('secret', 'set', 'PLUGINS_CI_KEY', '--env', $Environment, '-R', $Repo) 'setting PLUGINS_CI_KEY' $seed
        $seed = $null
        Remove-Item -Force -LiteralPath $CiKey
        Write-Skip "secret PLUGINS_CI_KEY set; deleted $CiKey"
    }
} else {
    $set = @(Invoke-Native 'gh' @('secret', 'list', '--env', $Environment, '-R', $Repo, '--json', 'name', '--jq', '.[].name') 'listing secrets')
    if ($set -notcontains 'PLUGINS_CI_KEY') {
        Stop-Setup "PLUGINS_CI_KEY is not set and $CiKey is gone: delete $CiPublic and run again with a new -CiKeyId"
    }
    Write-Skip 'secret PLUGINS_CI_KEY already set'
}
if ($DryRun) {
    Write-Skip "would set variable PLUGINS_CI_KEY_ID = $CiKeyId"
} else {
    $null = Invoke-Native 'gh' @('variable', 'set', 'PLUGINS_CI_KEY_ID', '--env', $Environment, '-R', $Repo, '--body', $CiKeyId) 'setting PLUGINS_CI_KEY_ID'
    Write-Skip "variable PLUGINS_CI_KEY_ID = $CiKeyId"
}

Write-Step 'keys.toml'
$text = (Get-Content -Raw -LiteralPath $KeysToml) -replace "`r`n", "`n"
# The placeholder paragraph goes once the keys are in.
$text = [regex]::Replace($text, "(?m)^#\n# PLACEHOLDER:.*\n(#.*\n)*", '')
$text = $text.TrimEnd("`n") + "`n"
foreach ($pair in @(@($ReleaseKeyId, $releaseEntry), @($CiKeyId, $ciEntry))) {
    if ($text -match "(?m)^id = `"$([regex]::Escape($pair[0]))`"") {
        if (-not $text.Contains($pair[1])) { Stop-Setup "keys.toml already lists $($pair[0]) with another public key" }
        Write-Skip "$($pair[0]) already listed"
    } else {
        $text += "`n" + $pair[1] + "`n"
    }
}
$target = if ($DryRun) { Join-Path $KeyDir 'keys.toml.preview' } else { $KeysToml }
Write-Utf8 $target $text
# sign_plugin.py reads it as CI will.
$check = 'import sys, pathlib; sys.path.insert(0, sys.argv[1]); import sign_plugin as s; ' +
    'k = s.read_keys(pathlib.Path(sys.argv[2])); r, c = k[sys.argv[3]], k[sys.argv[4]]; ' +
    'assert r.tiers == (s.TIERS[0],) and not r.index; assert s.TIERS[0] not in c.tiers and c.index'
$null = Invoke-Python @('-I', '-c', $check, $PSScriptRoot, $target, $ReleaseKeyId, $CiKeyId) 'checking keys.toml'
Write-Skip "wrote $target"
Write-Host ''
Write-Host $releaseEntry
Write-Host ''
Write-Host $ciEntry
Write-Host ''

if ($DryRun -or $NoPr) {
    Write-Host 'Done (no commit). Public entries above.' -ForegroundColor Green
    exit 0
}

Write-Step 'Pull request'
$branch = "$(Invoke-Native 'git' @('-C', $Root, 'rev-parse', '--abbrev-ref', 'HEAD') 'git rev-parse')".Trim()
if ($branch -eq 'HEAD' -or $branch -eq $Base -or $branch -eq 'staging' -or $branch -eq 'master') {
    $branch = 'h7-050/plugin-keys'
    $null = Invoke-Native 'git' @('-C', $Root, 'switch', '-q', '-c', $branch) 'git switch'
}
$null = Invoke-Native 'git' @('-C', $Root, 'add', 'server/plugins/host/src/packages/keys.toml') 'git add'
if (Test-Native 'git' @('-C', $Root, 'diff', '--cached', '--quiet')) {
    Write-Skip 'keys.toml unchanged: nothing to commit'
} else {
    $msg = "Keys: trust the release key $ReleaseKeyId and the CI key $CiKeyId`n`nPublic halves only (devtools/plugins/plugin-keys-setup.ps1).`n`n$Trailer"
    $null = Invoke-Native 'git' ($Author + @('-C', $Root, 'commit', '-q', '-m', $msg)) 'git commit'
}
$null = Invoke-Native 'git' @('-C', $Root, 'push', '-q', 'origin', "HEAD:refs/heads/$branch") 'git push'
$pr = Get-NativeOutput 'gh' @('pr', 'view', $branch, '-R', $Repo, '--json', 'url', '--jq', '.url')
if (-not $pr) {
    $body = "Adds the public halves of the plugin release key ($ReleaseKeyId, official builds) and the registry CI key ($CiKeyId, community and verified builds and the index) to keys.toml. Made with devtools/plugins/plugin-keys-setup.ps1; the CI key is in the $Environment environment."
    $pr = "$(Invoke-Native 'gh' @('pr', 'create', '-R', $Repo, '--base', $Base, '--head', $branch,
        '--title', 'Keys: trust the plugin release and CI keys', '--body', $body) 'gh pr create')".Trim()
}
Write-Host ''
Write-Host "Done. Pull request: $pr" -ForegroundColor Green
Write-Host "Back up $ReleaseKey somewhere offline (a USB stick), then keep it off this repo."
Write-Host 'After 0.5.0 is tagged and Plugins publish has run, counter-sign the official builds:'
Write-Host '  powershell -NoProfile -ExecutionPolicy Bypass -File devtools\plugins\plugin-keys-setup.ps1 -Countersign -H7Server <h7-server of that commit>'
