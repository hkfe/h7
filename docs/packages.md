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

The rest needs accounts and tokens only the owner has, so it is done by
hand (or by a workflow once its secret exists). Pre-releases (`-rc.N`)
are not published to any of them.

## Homebrew tap

One time:

1. Create the public repository `hkfe/homebrew-tap` with a `Formula/`
   folder.
2. Users then run `brew install hkfe/tap/h7`.

Each release:

```sh
gh release download v0.4.0 -R hkfe/h7 -p h7.rb
git -C homebrew-tap pull
cp h7.rb homebrew-tap/Formula/h7.rb
git -C homebrew-tap add Formula/h7.rb
git -C homebrew-tap commit -m "h7 0.4.0" && git -C homebrew-tap push
```

Check it with `brew install --build-from-source hkfe/tap/h7` and
`brew test h7`. To automate it later: a fine-grained token with
*Contents: read and write* on the tap only, saved as the secret
`TAP_TOKEN`, and a step after *Create the GitHub Release* that pushes the
file.

## Scoop bucket

One time:

1. Create the public repository `hkfe/scoop-bucket` with a `bucket/`
   folder.
2. Users then run `scoop bucket add hkfe https://github.com/hkfe/scoop-bucket`
   and `scoop install hkfe/h7`.

Each release: copy `h7.json` to `bucket/h7.json`, commit and push, as
for the tap. The manifest's `checkver` and `autoupdate` also let Scoop's
own [Excavator](https://github.com/ScoopInstaller/GithubActions) action
update it, in which case only the first copy is by hand.

## winget

winget's manifests live in `microsoft/winget-pkgs`, through a pull
request that Microsoft's bots validate.

One time: fork `microsoft/winget-pkgs` into the owner's account.

Each release (from a Windows machine with `wingetcreate`, or by hand):

```sh
gh release download v0.4.0 -R hkfe/h7 -p "hkfe.H7*.yaml" -D manifests/h/hkfe/H7/0.4.0
winget validate manifests/h/hkfe/H7/0.4.0
wingetcreate submit manifests/h/hkfe/H7/0.4.0 --token <a classic token with public_repo>
```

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
