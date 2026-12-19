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

Where each one lives:

| Package manager | Where | Install |
|---|---|---|
| Homebrew | [hkfe/homebrew-h7](https://github.com/hkfe/homebrew-h7), `Formula/h7.rb` | `brew install hkfe/h7/h7` |
| Scoop | [hkfe/scoop-h7](https://github.com/hkfe/scoop-h7), `bucket/h7.json` | `scoop bucket add h7 https://github.com/hkfe/scoop-h7`, then `scoop install h7` |
| winget | `manifests/h/hkfe/H7/<version>/` in [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) (0.4.0: [PR #511578](https://github.com/microsoft/winget-pkgs/pull/511578)) | `winget install hkfe.H7` |
| .deb | the release assets only | `sudo apt install ./h7_<version>_amd64.deb` |
| Docker | `ghcr.io/hkfe/h7-server` (public), pushed by `docker.yml` | `docker pull ghcr.io/hkfe/h7-server` |

Publishing to the tap, the bucket and winget is done by hand after each
release (or by a workflow once its secret exists). Pre-releases (`-rc.N`)
are not published to any of them.

## Homebrew tap

The public repository `hkfe/homebrew-h7` holds `Formula/h7.rb` and a
README. Users run `brew install hkfe/h7/h7`.

Each release:

```sh
gh release download vX.Y.Z -R hkfe/h7 -p h7.rb
git -C homebrew-h7 pull
cp h7.rb homebrew-h7/Formula/h7.rb
git -C homebrew-h7 add Formula/h7.rb
git -C homebrew-h7 commit -m "h7 X.Y.Z" && git -C homebrew-h7 push
```

Check it with `brew install hkfe/h7/h7` and `brew test h7`. To automate
it later: a fine-grained token with *Contents: read and write* on the
tap only, saved as the secret `TAP_TOKEN`, and a step after *Create the
GitHub Release* that pushes the file.

## Scoop bucket

The public repository `hkfe/scoop-h7` holds `bucket/h7.json` and a
README. Users run `scoop bucket add h7 https://github.com/hkfe/scoop-h7`
and `scoop install h7`.

Each release: copy the release's `h7.json` to `bucket/h7.json`, commit
and push, as for the tap. The manifest's `checkver` and `autoupdate` also
let Scoop's own [Excavator](https://github.com/ScoopInstaller/GithubActions)
action update it.

## winget

winget's manifests live in `microsoft/winget-pkgs`, through a pull
request that Microsoft's bots validate. The fork is `hkfe/winget-pkgs`.
The first submission, 0.4.0, is
[microsoft/winget-pkgs#511578](https://github.com/microsoft/winget-pkgs/pull/511578);
it waits on Microsoft's CLA, which the owner signs once by following the
CLA bot's link on that pull request.

Each release (one version per pull request, manifest files only):

```sh
gh release download vX.Y.Z -R hkfe/h7 -p "hkfe.H7*.yaml" -D manifests/h/hkfe/H7/X.Y.Z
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

To automate it later: `vedantmgoyal9/winget-releaser` in `release.yml`,
with a classic token (`public_repo`) saved as `WINGET_TOKEN`.

## apt or yum repositories

Not yet: the .debs are release assets only. A signed apt repository (on
GitHub Pages, for example) needs a GPG key held as a secret, and is worth
it once people ask for `apt upgrade`.
