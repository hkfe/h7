# Packages: Homebrew, Scoop, winget and .deb

Every release carries the recipes for four package managers, made from
its own archives by `.github/scripts/packages.py` (the *Package recipes*
step of `release.yml`):

| Asset | For | Covers |
|---|---|---|
| `h7.rb` | Homebrew (macOS, Linux) | the macOS and Linux archives, per CPU |
| `h7.json` | Scoop (Windows) | the Windows x64 and Arm64 zips, with `checkver` and `autoupdate` |
| `hkfe.H7.yaml`, `hkfe.H7.installer.yaml`, `hkfe.H7.locale.en-US.yaml` | winget (Windows) | a portable zip with `h7` and `h7-server` as commands |
| `h7_<version>_amd64.deb`, `h7_<version>_arm64.deb` | Debian, Ubuntu | `/usr/lib/h7`, `/usr/bin/h7`, `/usr/bin/h7-server`, a systemd user unit; listed in `SHA256SUMS` |

The .debs can be installed straight from the release:

```sh
curl -fsSLO https://github.com/hkfe/h7/releases/download/v0.4.0/h7_0.4.0_amd64.deb
sudo apt install ./h7_0.4.0_amd64.deb
```

Each install made this way writes a `packaged-by` file next to `h7`
(`brew`, `scoop`, `deb`; the Docker image writes `docker`; a winget
install is known by its folder). `h7 update` reads it and names the
package manager's own update command instead of updating H7 itself (it
needs Python for that, as for any `h7 update`). Scoop will not update
while `h7-server.exe` runs: close H7 and run `h7 stop` first.

Where each one lives (all in this repository, except winget's copy):

| Package manager | Where | Install |
|---|---|---|
| Homebrew | [`HomebrewFormula/h7.rb`](../../HomebrewFormula/h7.rb): hkfe/h7 is its own tap | `brew tap hkfe/h7 https://github.com/hkfe/h7`, then `brew install hkfe/h7/h7` |
| Scoop | [`packaging/scoop/h7.json`](../../packaging/scoop/h7.json), installed by URL | `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json` |
| winget | [`packaging/winget/`](../../packaging/winget/) here; published as `manifests/h/hkfe/H7/<version>/` in [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) (0.4.0: [PR #511578](https://github.com/microsoft/winget-pkgs/pull/511578)) | `winget install hkfe.H7` |
| .deb | the release assets only | `sudo apt install ./h7_<version>_amd64.deb` |
| Docker | `ghcr.io/hkfe/h7-server` (public), pushed by `docker.yml` | `docker pull ghcr.io/hkfe/h7-server` |

The files here are always the latest release's (never a staging build),
copied from its assets. Brew and Scoop read them from `staging`, the
default branch. Pre-releases (`-rc.N`) are not published anywhere.

Each release does this itself: after the GitHub Release is published,
the `packages` job of `tag-release.yml` downloads the release's `h7.rb`,
`h7.json` and `hkfe.H7*.yaml`, and opens the pull request
"Packages: X.Y.Z formula and manifests" into staging on the branch
`packages/vX.Y.Z`. Like the back-merge, it starts CI itself and merges
itself once `ci` is green. If the job fails, re-run it, or copy the three
kinds of file by hand and open the same pull request.

The separate repositories `hkfe/homebrew-h7` and `hkfe/scoop-h7` are
archived: their READMEs point here.

## Homebrew

hkfe/h7 is the tap. Homebrew looks for formulae in `Formula/`, then
`HomebrewFormula/`, then the repository's root, on its default branch;
`HomebrewFormula/` says what it is and keeps the formula out of the
source tree. It has to stay at the top level for brew to find it.

Because the repository is not named `homebrew-h7`, the tap needs its
URL once:

```sh
brew tap hkfe/h7 https://github.com/hkfe/h7
brew install hkfe/h7/h7
```

`brew upgrade h7` then follows the formula on `staging`. Someone who
tapped the old `hkfe/homebrew-h7` moves over with
`brew untap --force hkfe/h7` and the two commands above (the installed
h7 stays).

Check a new formula with `brew install hkfe/h7/h7` and `brew test h7`.

## Scoop

No bucket: Scoop installs straight from the manifest's URL,

```powershell
scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json
```

and remembers that URL. `scoop update h7` and `scoop status` read the
manifest from it again, so they see each new release once the file on
`staging` changes. The manifest's `checkver` and
`autoupdate` are kept for anyone who copies it into a bucket of their own.

## winget

winget's manifests live in `microsoft/winget-pkgs`, through a pull
request that Microsoft's bots validate. The fork is `hkfe/winget-pkgs`.
The first submission, 0.4.0, is
[microsoft/winget-pkgs#511578](https://github.com/microsoft/winget-pkgs/pull/511578);
it waits on Microsoft's CLA, which the owner signs once by following the
CLA bot's link on that pull request. Microsoft only installs from
winget-pkgs, so that copy has to stay there; `packaging/winget/` keeps
the latest release's three files here (for 0.4.0, the ones submitted in
#511578).

Each release (one version per pull request, manifest files only):

```sh
mkdir -p manifests/h/hkfe/H7/X.Y.Z
cp packaging/winget/hkfe.H7*.yaml manifests/h/hkfe/H7/X.Y.Z/
winget validate --manifest manifests/h/hkfe/H7/X.Y.Z
```

Then push the three files to a branch of the fork and open the pull
request "New version: hkfe.H7 version X.Y.Z" with winget-pkgs' template
(or `wingetcreate submit manifests/h/hkfe/H7/X.Y.Z --token <a classic
token with public_repo>`). winget-pkgs asks for its newest manifest
schema, 1.28.0: releases after 0.4.0 write it (#679); the 0.4.0 files
were moved from 1.10.0 by hand.

Users then run `winget install hkfe.H7`. Two things to know:

- The zip is installed as a *portable* package: winget links `h7` and
  `h7-server` into its Links folder. `h7 update` sees the winget folder
  and says `winget upgrade hkfe.H7` instead. `h7 plugin` looks for `h7pkg/` next
  to `h7`, so it needs `H7_PKG` set to the package's `h7pkg` folder until
  that is handled.
- Without Authenticode signing, SmartScreen may warn on first run of a
  browser download; winget installs are affected less.

The `winget` job of `tag-release.yml` does this submission with
`wingetcreate submit` when the secret `WINGET_TOKEN` exists: a classic
token with `public_repo` from the account that owns the fork. Without the
secret it only leaves a notice, and the steps above are done by hand.

## apt or yum repositories

Not yet: the .debs are release assets only. A signed apt repository (on
GitHub Pages, for example) needs a GPG key held as a secret, and is worth
it once people ask for `apt upgrade`.
