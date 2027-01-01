# Releasing H7

## Branches

| Branch | Holds | Changes by |
| --- | --- | --- |
| `staging` | Integration: what the next release will contain. **The default branch.** | Feature PRs, back-merge PRs |
| `master` | Released code. Every release is a tag on it. | Release PRs, hotfix PRs |
| feature branches | One change each. | You |

```
feature/x ──PR──► staging ──"Release vX.Y.Z" PR──► master ──tag vX.Y.Z──► GitHub Release
                     ▲                                │
                     └────────"Back-merge vX.Y.Z" PR──┘
```

- Branch features from `staging` and open the PR into `staging`. The
  required checks (below) must pass before it merges.
- Nothing reaches `master` except a release PR or a hotfix PR.
- Release and back-merge PRs merge with **Create a merge commit**, never
  squash or rebase: `master` has to stay an ancestor of `staging`, or the
  next release PR conflicts.
- The PR's `## Changelog` section (else its title) becomes its CHANGELOG
  entry, under its merge day: see [The changelog](#the-changelog).

## Versions

H7 uses [Semantic Versioning](https://semver.org). The one place the version
lives is `[workspace.package] version` in the root `Cargo.toml`. Every crate
inherits it, the TUI's build reads it (`clients/tui/scripts/build.ts`), and
`h7 --version` and `h7-server --version` print it. `clients/tui/package.json` and
`clients/tui/package-lock.json` are kept equal to it, and so are the desktop
app's (`package.json`, `package-lock.json`, `src-tauri/Cargo.toml` and
`src-tauri/Cargo.lock` in `clients/desktop/`) and the default plugins
in `plugins/` (`devtools/scripts/registry.py bump`, which `release.py
set-version` runs). Do not edit any of them by hand: the *Prepare release*
workflow does, and commits them in either source layout.

- `patch` (0.2.0 → 0.2.1): fixes only.
- `minor` (0.2.1 → 0.3.0): new features. **Before 1.0.0, breaking changes also
  bump minor**, not major.
- `major` (0.x → 1.0.0, then 1.x → 2.0.0): from 0.x this is the deliberate move
  to 1.0.0; after that, breaking changes.
- Pre-releases (`0.3.0-rc.1`): give the exact version in the `version` input.
  Only a version with such a suffix is marked *pre-release* on GitHub; plain
  0.x versions are normal releases.

Tags are `vX.Y.Z` and always match `Cargo.toml` on the tagged commit.

## Cutting a release

1. **Actions → Prepare release → Run workflow.** Leave *Use workflow from* on
   `staging`, pick `bump` (or type an exact `version`), leave `from` on
   `staging`, and run it. From the shell:
   `gh workflow run prepare-release.yml --ref staging -f version=0.2.0 -f from=staging -f summary="..."`.
   `summary` (optional) is the release's Overall paragraph.

   It computes the version, bumps `Cargo.toml`, `Cargo.lock`, the TUI's
   package files and the desktop app's, turns `## [Unreleased]` in `CHANGELOG.md` into a
   new `## [X.Y.Z] - date` section with the days of the PRs merged since the
   last tag and an Overall paragraph ([The changelog](#the-changelog)), commits that
   on `release/vX.Y.Z` and opens the PR **Release vX.Y.Z** into `master`. It also starts the required
   workflow (CI, which builds the archives too) on that
   branch, and the [release checks](#release-checks-layer-3). It refuses
   to start while a nightly issue is open.
2. Review the PR. Edit `CHANGELOG.md` on the `release/vX.Y.Z` branch if the
   entry needs work (write the `**Overall:**` paragraph if it is still the
   placeholder, fold related entries, drop noise).
3. **Merge the PR** with *Create a merge commit* once its checks are green.

That is all. The push to `master` runs *Tag release*, which:

- tags the merge commit `vX.Y.Z` (annotated) because that version has no tag
  yet (any push to `master` whose version is already tagged does nothing);
- runs *Release*: checks that the tag matches the Cargo version and is on
  `master`, runs *Build* for the tag, and publishes the GitHub Release
  `vX.Y.Z` with the CHANGELOG section as its notes;
- opens **Back-merge vX.Y.Z into staging** (branch `back-merge/vX.Y.Z`, cut
  from the release commit) so `staging` gets the version bump and the
  changelog, starts the required workflows on it, and turns on auto-merge
  (*Create a merge commit*; it needs *Allow auto-merge* in the repository
  settings): it merges itself once `ci` is green. If it conflicts, resolve
  on the `back-merge/vX.Y.Z` branch (merge `origin/staging` into it, never
  rebase) and it merges then. If it sits there green, merge it by hand.

It also builds the server image `ghcr.io/hkfe/h7-server` from the
release's Linux archives (`docker.yml`, a job of its own: if it fails, the
release and the back-merge are unaffected; retry with *Actions → Docker*
and the tag). See [docs/reference/docker.md](../reference/docker.md).

And it opens **Packages: X.Y.Z formula and manifests** (branch
`packages/vX.Y.Z`), which copies the release's Homebrew formula, Scoop
manifest and winget manifests into staging, where `brew` and `scoop` read
them; it merges itself once `ci` is green, like the back-merge. With the
secret `WINGET_TOKEN`, the `winget` job also submits the manifests to
microsoft/winget-pkgs. Pre-releases skip both. See
[docs/reference/packages.md](../reference/packages.md).

Why the build runs inside *Tag release* rather than on a tag push: a tag
pushed with the workflow's `GITHUB_TOKEN` does not start other workflows,
so a `push: tags` trigger would never fire. *Tag release* therefore calls
`release.yml`, which calls `build.yml`, as reusable workflows. For the same
reason the release workflows start CI themselves
(`gh workflow run`) on the branches they push. No personal token or app is
needed.

### What a release contains

For each target, `h7-X.Y.Z-<target>.zip` (Windows) or `.tar.gz` (the rest),
holding:

- `h7` and `h7-server` (`.exe` on Windows), both smoke tested with
  `--version`;
- `h7pkg/`, the plugin install handler (needs Python 3.9 or newer);
- `h7up/`, the updater behind `h7 update` (Python 3.9 or newer);
- `LICENSE`, `CHANGELOG.md` and a short `README.txt`.

Targets: `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`,
`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
`aarch64-apple-darwin` and `x86_64-apple-darwin`. On Linux, `h7-server`
is built with `cargo zigbuild` against glibc 2.28, so it runs on Debian
10, RHEL 8, Ubuntu 20.04 and newer; the smoke test fails a build that
needs a newer glibc. The release also has
`SHA256SUMS`, covering every archive.

### How installs pick a release up

`h7 update` on an H7 unpacked from an archive (or installed into
`~/.h7/versions/` by an earlier such update: `install.json` says
`"mode": "release"`) reads `GET /repos/hkfe/h7/releases` without a
token, takes the highest version that is not a draft and, unless the
user passed `--pre`, not a pre-release, and downloads
`h7-<version>-<target>.(zip|tar.gz)` and `SHA256SUMS` from it
(`packaging/h7up/release.py`). So for every release:

- keep the archive names and the single top folder of the same name
  that build.yml packs, and keep `SHA256SUMS` listing every archive;
- a release without an archive for some target tells the users on it
  that it has no build for them; nothing is installed;
- a pre-release (`X.Y.Z-rc.N`) must be marked *pre-release* on GitHub
  (release.yml does), or every release install takes it;
- deleting or retagging a published release changes what `h7 update`
  offers at once.

The updater inside an archive is the one that runs: the `h7up/` of 0.2.0
predates release mode, so an H7 unpacked from 0.2.0 answers `h7 update`
with "was not installed with install.py". Those users download the next
archive by hand once; from then on `h7 update` works.

### The first release

There are no tags yet. Iteration 01 sat at `0.1.0` and was never released.
`Cargo.toml` says `0.2.0`: run *Prepare release* with `version` = `0.2.0`
(allowed because the current version has no tag). To rehearse first, use
`0.2.0-rc.1`: it is marked as a pre-release, so it does not become
*Latest*. The first release lists no PR titles in its CHANGELOG section,
since the history before it includes iteration 01's; the `[Unreleased]`
notes cover it.

### The site at the next release

`api/` and `vercel.json` moved into `site/` on `staging` (`site/api/`,
`site/vercel.json`), and the build now serves `site/dist/`. The Vercel
project `h7` still builds from the repository root, which is right for
`master` until the release that brings the move. At that release:

1. Right before merging the **Release vX.Y.Z** PR into `master`, set the
   Vercel project's Root Directory to `site` (*Settings → Build and
   Deployment → Root Directory*). Leave *Include files outside the root
   directory in the Build Step* on (the default): the build command,
   `bash ../devtools/scripts/site-build.sh`, reads `docs/`, `plugins/`,
   `packaging/install/` and `devtools/`.
2. Merge the PR. The push to `master` deploys production with
   `site/vercel.json`.
3. Check https://h7.adam.lol/install.sh, /install.ps1, /docs, /plugins and
   /api/tokens (`GET` answers the total). If any is wrong, roll production back
   to the previous deployment (Vercel's *Instant Rollback*, which keeps
   that deployment's build) and fix forward on `staging`.

Then delete this section.

## Release checks (layer 3)

The PR gate (`ci`, Linux and Windows) runs fast contract tests only, and
the nightly runs the heavy suites. What only a release pays for runs in
`.github/workflows/release-checks.yml`, on every pull request into
`master` (release and hotfix PRs), on *Run workflow* with a `ref`, and as a
reusable workflow (`workflow_call`). *Prepare release* starts it on the
release branch, as it starts CI, because a branch pushed with
`GITHUB_TOKEN` starts no `pull_request` runs. Each job's time slice is its
`timeout-minutes`: a suite that runs past it is red, and no test inside
has a timeout of its own. A *Run workflow* `ref` is what every job checks
out, `installers` and `upgrade` included.

| Job | What it checks | OS | Slice |
| --- | --- | --- | --- |
| `nightly-clear` | No open issue in `hkfe/h7` has the label `nightly`; lists them otherwise. | Linux | 5 min |
| `e2e` | Builds `fake-claude` and runs `cargo test --locked -p h7-e2e -- --ignored`: the whole-app scenarios in `devtools/e2e`, which link the 0.6 crates in-process and spawn only the fake agent CLIs (the real `h7` and `h7-server` binaries run in `upgrade`). A ref without `devtools/e2e`, or a run in which no scenario ran, fails with a message saying so; it is never skipped. | Linux, Windows, macOS | 45 min |
| `soak` | Every `server/**/soak.sh`, side by side, with `SOAK_MINUTES=20`. None on the ref is a notice, so a green leg can mean no soak ran (the job summary then says `soak: none`). A failing leg uploads the seeds and logs as the artifact `soak-<os>`. | Linux, Windows, macOS | 40 min |
| `registry` | Builds `h7-server` and runs `plugin check --strict` on every plugin of `plugins/registry.toml` not marked incompatible (`devtools/registry/gates.py starts`): each must start on this H7 (contract spec 9.3). An empty list fails. | Linux | 30 min |
| `installers` | `install.yml`: the install scripts against a fake release. | Linux, Windows, macOS | its own |
| `upgrade` | `upgrade.yml`: a source install of the last old-layout release runs `h7 update` to this ref. Runs after `installers` (both name their concurrency group after the caller, so side by side one would cancel the other). | Linux, Windows, macOS | its own |
| `release-checks` | Green only when every job above passed. *Tag release* reads this check (below). | Linux | 5 min |

**Release-only tests.** The `h7-e2e` tests carry `#[ignore = "nightly"]`
like every heavy test, but the nightly excludes the crate
(`--exclude h7-e2e`), so they run here and nowhere else. Keep that
exclusion: it is how each layer runs each test once.

**The macOS tests run only here.** `ci` tests on Linux and Windows and
only builds the macOS targets; nothing before a release tests on macOS,
so a macOS break shows up on the release PR. Fix it there (on the `release/vX.Y.Z` branch) or in a PR
into `staging` and prepare the release again.

**The nightly block.** A red nightly opens an issue labelled `nightly`,
and its next green run closes it. While any such issue is open:

- *Prepare release* refuses before it bumps anything;
- `nightly-clear`, and so `release-checks`, is red on the release PR;
- *Tag release* does not tag the merge commit (its `tag` job fails, so
  nothing is built or published). Once the issues are closed, re-run the
  failed *Tag release* run: it tags the same commit if `master` has not
  moved since.

To release anyway, fix the suite or close the issue with a comment saying
why the failure does not block this release.

**A red layer 3 blocks the tag.** `release-checks` is not one of the
required checks (`ci` and `parity`), so a release PR can be merged while
it is red or still running. *Tag release* then refuses: it tags the merge
commit only when a `release-checks` check on the merged PR's head commit
concluded green (any run on that commit counts). Make it green on the
PR (re-run it, or fix the branch), then re-run the failed *Tag release*
run; it tags the same commit if `master` has not moved since. Adding
`release-checks` to `master`'s required checks would stop the merge
itself; that is a repository setting for the owner.

**Not yet covered (TODO):** client conformance (the TUI and SDK clients
against the release's server) has no suite yet; it joins this workflow as
a job of its own when it exists.

## Nightly builds and pull request previews

Rolling pre-releases sit next to the tagged releases. None of them touches
`Cargo.toml` or `CHANGELOG.md`, and none is ever *Latest*.

- **`nightly`** (`.github/workflows/nightly.yml`): every night at 03:41
  UTC, a build of `staging` for every target, published as the
  pre-release `nightly` with `SHA256SUMS` and `manifest.json`. The
  version is the next minor after the last stable tag plus the UTC time
  (`0.4.0-nightly.202612190341`), so each night sorts after the last, and
  after the release before it. A night when `staging` has not moved is
  skipped; *Actions → Nightly → Run workflow* (with `force`) builds one at
  any time. A red night opens or updates the issue "Nightly build broken"
  (label `nightly`). Users follow it with `h7 update --channel nightly`.
- **`nightly-v2`** (the same workflow, through
  `.github/workflows/nightly-branch.yml`): the same night's build of the
  `v2` branch, where the 0.5.0 work lands until it merges into `staging`
  (decision D8). Its version is `0.5.0-nightly-v2.<time>` and its issue
  "Nightly v2 build broken". It is skipped while there is no `v2` branch.
  Users follow it with `h7 update --channel nightly-v2`.
- **`preview-pr-<N>`** (`.github/workflows/preview.yml`): label a pull
  request `preview` and every push to it builds every target and replaces
  the pre-release `preview-pr-<N>` (`0.4.0-pr.<N>.<time>`). Closing the
  pull request or removing the label deletes it. Branches of this
  repository only, never forks. Testers run `h7 update --pr N`, and go
  back with `h7 update --channel stable`.

Both are replaced whole (deleted, then created at the new commit), so a
download never mixes two builds; `h7 update` reads the version from the
archive names. The binaries inside print the `Cargo.toml` version
(`h7 --version` says `0.3.0` in a `0.4.0-nightly...` build).

## Nightly (layer 2)

The pull request gate (`ci`) runs fast contract tests. What is too slow
for it runs every night in `.github/workflows/nightly-tests.yml`
(*Nightly tests*), on GitHub's runners. Each suite has a fixed time
slice, and a suite that runs out of time is red:

| Suite | What it runs | Slice |
|---|---|---|
| `ignores` | `.github/scripts/check_ignores.py`: every `#[ignore]` reads `#[ignore = "nightly"]` | 5 min |
| `deep` | `cargo nextest run --workspace --exclude h7-e2e --run-ignored all --profile nightly` with `PROPTEST_CASES=20000`: every heavy test marked `#[ignore = "nightly"]`, and every property test at depth, and the end-to-end tests of the TS SDK against the real gateway (Bun from `sdk/ts`'s `npm ci`, in `H7_SDK_BUN`). Split in hash partitions (`--partition hash:k/n`), one job each | 120 min a partition |
| `fuzz` | 6 cargo-fuzz targets a night, rotating by the days since 2026-01-01 (devtools/fuzz/README.md) | 15 min a target |

`.github/scripts/nightly_plan.py` prints the night's plan (fuzz
targets, and for the suites still to come one sanitizer crate, one
mutation-testing crate, and the loom and shuttle crates). A manual run
(*Actions -> Nightly tests -> Run workflow*) can pick `suites`, cut every
suite to 2 minutes (`smoke`), and override the plan. A pull request that
changes the workflow or its scripts runs every suite in smoke mode.

A red suite opens or updates the issue "Nightly red: <suite>", with the
labels `nightly` and `nightly:<suite>` (created when missing); the next
green run of that suite closes it, and a skipped suite leaves it open.
A suite that tests a different slice each night has one issue per slice:
a red fuzz target opens "Nightly red: fuzz <target>", and only a green
run of that same target closes it, so a green night of other targets
never hides it. Only runs on the default branch or on `core-0.6` touch
issues. **An open `nightly` issue blocks the next release**: fix the
suite, or the test, before cutting one. The report job also checks that
`gh` still takes every flag `nightly_issue.py` passes and returns the
fields it reads (`--check-gh`); the tests' fake `gh` passes the same
check.

GitHub starts a scheduled or manual run only of a workflow on the
default branch (`staging`); the schedule is 02:30 UTC. Until the
workflow is on `staging`, only a pull request that changes it runs it
(smoke), unless a workflow on `staging` calls it (`workflow_call`,
granting `issues: write` and passing `ref: core-0.6`, so the jobs check
out and test `core-0.6`, not `staging`).

## The changelog

`CHANGELOG.md` is by release, then by day, short and product focused:

```markdown
## [Unreleased]

### 2 January 2027

- **Plugins show their health.** The manager lists each plugin's problems
  and what to do about them.
  Technical: new `plugin.health()` call.
  Done by: Adam Bell (@hkfe)

## [0.6.3] - 2026-12-31

**Overall:** Two or three plain sentences on what this release means for
users.

### 31 December 2026

- ...
```

- A release section is `## [X.Y.Z] - YYYY-MM-DD`. It opens with an
  `**Overall:**` paragraph, then one `### D Month YYYY` per day with
  changes, newest first. `[Unreleased]` has no Overall. The website's
  changelog page reads these exact headings and hides `[Unreleased]`.
- A day is the PR's merge date in UTC.
- Each entry comes from the PR body's `## Changelog` block (in the PR
  template): a bold line ending with a period, one or two short sentences,
  an optional `Technical:` line (for plugin authors, client authors and
  upgraders) and an optional `Upgrading:` line. No block: the title, in
  bold. `breaking` with no `Upgrading:` line adds one.
- `Done by:` comes from the PR's author: `hkfe` is `Adam Bell (@hkfe)`,
  `Bressie10` is `Ultan Breslin (@Bressie10)`, anyone else `@login`, and
  bots are not listed (`AUTHORS` in `release.py`).
- `Group: <key>` in the block folds the PRs of one day with that key into
  one entry: the first PR's text wins, and each person is listed once.
- No entry: a block that says `none`, and `changelog:skip`, `type:ci`,
  `type:chore` and `type:release` PRs; `type:docs` and `type:test` PRs
  unless their block says something.

*Prepare release* (`release.py changelog`) turns `## [Unreleased]` into the
new version's heading, keeps the days under it, and adds the days of the
PRs merged since the last tag. A day already written under `[Unreleased]`
is kept as written and not generated, so a day can be edited by hand ahead
of the release. The Overall paragraph comes from the workflow's `summary`
input, else from an `**Overall:**` paragraph written under `[Unreleased]`,
else it is a placeholder: write it on the `release/vX.Y.Z` branch. The
release checks (`release.py check-section`) stay red while the placeholder
is there. The GitHub Release notes are the same section, days and Done by
lines included. To see what the next release would add, without changing
anything:

```sh
gh pr list --state merged --limit 1000 --json number,title,mergeCommit,mergedAt,author,labels,body > prs.json
python3 .github/scripts/release.py notes prs.json --since "$(git describe --tags --abbrev=0 origin/master)" --until origin/staging
```

(`--until origin/master` previews a hotfix release instead.)

To fix an entry: before the release, edit the PR's `## Changelog` block
(the source of truth); during it, edit `CHANGELOG.md` on the
`release/vX.Y.Z` branch. Plugin `CHANGELOG.md` files under `plugins/` keep
their own `## <version>` sections.

## Hotfixes

A hotfix is a patch release cut from `master`, for a fix that cannot wait
for what `staging` holds.

1. **The fix.** Branch from `master` and open the PR into **`master`**:

   ```sh
   git fetch origin
   git switch -c hotfix/<name> origin/master
   # fix, commit, push
   gh pr create --base master --label type:fix --title "Fix: ..."
   ```

   Give it a `## Changelog` line; it goes into the release notes. Keep it
   to the fix: no protocol change (a hotfix never moves `PROTOCOL`), no
   refactor. When `ci` is green, merge it with a merge commit. Nothing is
   released yet: the version did not change. One hotfix at a time: two
   would claim the same patch number.
2. **The release.** *Actions → Prepare release* with `bump` = `patch` and
   `from` = `master`:

   ```sh
   gh workflow run prepare-release.yml --ref staging -f bump=patch -f from=master
   ```

   It opens **Release vX.Y.Z** into `master`, with the hotfix PR in its
   changelog. Review it, and merge it when `ci` is green: *Tag release*
   tags, builds, publishes, and opens the back-merge.
3. **Back into staging.** The **Back-merge vX.Y.Z** PR merges itself when
   it is clean. If the fix touches code `staging` has changed since, it
   conflicts: merge `origin/staging` into `back-merge/vX.Y.Z`, resolve,
   push (never force), and it merges once `ci` is green. The same fix may
   already be on `staging` in another form: keep `staging`'s version and
   the release's version bump.

### Back-merges across the move

v0.3 moved the source tree (`crates/` to `protocol/` and `server/`, `tui/`
to `clients/tui/`). A hotfix cut from a `master` older than the move can
add files under `tui/` or `crates/`, and its back-merge pull request then
conflicts. Merge `origin/staging` into the back-merge branch locally with
`git -c merge.directoryRenames=true merge origin/staging`, move any file
left under `tui/` or `crates/` (`git ls-files crates tui` must print
nothing), and push. Never force-push.

## Retrying a failed release

- *Tag release* failed **before** creating the tag: fix the cause and re-run
  the failed run (or push another commit to `master`); it tags then.
- The tag exists but the build or publish failed: fix the workflow (via a
  hotfix PR if the fix is in the repository), then **Actions → Release → Run
  workflow** with `tag` = `vX.Y.Z`. It refuses if a GitHub Release with that
  tag already exists.
- The back-merge PR is missing: open it by hand, `back-merge/vX.Y.Z` (or
  `master`) into `staging`, merge commit.

## Undoing a bad release

Never reuse a version number that has been published: someone may have the
binaries.

1. Hide it at once: edit the GitHub Release and tick *Set as a pre-release*
   (it stops being *Latest*), or delete it:
   `gh release delete vX.Y.Z --yes` (keep the tag).
2. Ship the fix as a new patch release through the hotfix steps.

Only delete the **tag** too (`git push origin :refs/tags/vX.Y.Z`) if the
release must vanish entirely, and bump the version in the same go: while
`Cargo.toml` on `master` still says X.Y.Z and the tag is gone, the next push to
`master` tags and releases X.Y.Z again.

## Repository settings

These live in GitHub, not in files, so the workflows cannot set them.

1. **Default branch**: `staging`. *Prepare release* runs from it, and new
   PRs target it.
2. **Workflow permissions** (*Settings → Actions → General*): the default
   read token is fine (each workflow asks for what it needs). Tick **Allow
   GitHub Actions to create and approve pull requests**, or *Prepare
   release* and the back-merge cannot open PRs.
3. **Merge buttons**: keep **Allow merge commits** on.
4. **Rulesets** on `staging` and on `master`, one each, and on `v2`
   while it lives (plan M0.8):
   - restrict deletions, block force pushes;
   - require a pull request, 0 approvals (a solo project), merge method
     **merge** only;
   - require the status check `ci` (GitHub Actions), the gate at the end
     of `.github/workflows/ci.yml`. It passes when every job the change
     needed passed; jobs skipped as irrelevant count as passed. It runs on
     every PR (and in a merge queue, `merge_group`, should one become
     available), and the release workflows start it on the branches they
     push.
   - require `parity` (`.github/workflows/parity.yml`, the parity
     ledger's gate) only on a branch that holds `parity.yml`. A pull
     request's runs take their workflows from its merge with the base, so
     a PR into a branch without the file never reports `parity`, and a
     required check would block it forever. `parity.yml` lands on `v2`
     first (M1-M9 tick ledger rows there), so:
     - `v2`: require it in the ruleset that protects `v2` like `staging`
       (plan M0.8; `v2` has no ruleset yet).
     - `staging`: only after the `v2` → `staging` merge (M10.1) brings
       it. Track R PRs into `staging` until then have no Parity run.
     - `master`: only after the first release that brings it. A hotfix
       branch cut from a `master` without it cannot produce the check.
       Between the M10.1 merge and that release, `tag-release.yml` on
       `master` dispatches only `ci.yml` for the back-merge, and its PR,
       opened with `GITHUB_TOKEN`, starts no `pull_request` runs, so
       `parity` never reports on it. Start it by hand: close and reopen
       the back-merge PR, or push a commit to its branch as yourself
       (merge `origin/staging` into it).
   - do not require the per-job checks (`rust (...)`, `tui (...)`,
     ...): they skip when a change does not need them. Do not
     require `hygiene`, `dispatch-link` or `dispatch-ci`: they skip forks
     and non-dispatch PRs.
   - no bypass for GitHub Actions: the workflows never push to `master` or
     `staging`, only to `release/*`, `back-merge/*`, `packages/*` and
     `plugin-index` branches and tags.
5. **Tags** (optional): a tag ruleset on `v*` restricting deletion and
   update. Do not restrict creation, or *Tag release* cannot push tags.
6. **Private vulnerability reporting** on (*Settings → Security*):
   [.github/SECURITY.md](../../.github/SECURITY.md) relies on it.
7. **The `plugins-publish` environment** (*Settings → Environments*):
   deployment branches `staging` only, the secret `PLUGINS_CI_KEY` and the
   variable `PLUGINS_CI_KEY_ID` (see [Plugin signing](#plugin-signing)).
   Optional: the secret `H7_SITE_DEPLOY_HOOK`, a Vercel deploy hook for
   h7.adam.lol's production branch, so a new index is served at once.

## Plugin signing

H7 installs a registry plugin only when its build and the index verify
against the keys in `server/plugins/host/src/packages/keys.toml` (design spec 9.1).
`devtools/plugins/sign_plugin.py` makes and uses them; its docstring has the details.

- **The keys, once.** On the maintainer's PC, from a clone of `hkfe/h7`
  signed in to `gh` as the repo owner:
  `powershell -NoProfile -ExecutionPolicy Bypass -File devtools/plugins/plugin-keys-setup.ps1`.
  It makes the release key `release-2027` (tiers `official`) in
  `%USERPROFILE%\.h7-release-keys\` (`-KeyDir` to change; refused inside a
  repo; readable by you only), and the CI key `ci-2027` (tiers
  `community,verified`, and the index). It puts the CI key in the
  `plugins-publish` environment's secret `PLUGINS_CI_KEY` (on stdin) and
  its id in the environment's variable `PLUGINS_CI_KEY_ID`, then deletes
  the local copy. It creates or updates that environment (deployments
  from `staging` only; the repo owner must approve, unless `-NoReviewer`).
  It writes both public entries into `keys.toml` and pushes them in a pull
  request (into the branch it runs on, or a new `h7-050/plugin-keys` one
  into `v2`). `-DryRun` makes the keys and a `keys.toml.preview` in
  `-KeyDir` and writes nothing to GitHub. It never prints a private key and
  can be run again after a failure. Back up the release key offline.
  By hand, the same is
  `python devtools/plugins/sign_plugin.py keygen --id release-2027 --tiers official --out release.key` and
  `python devtools/plugins/sign_plugin.py keygen --id ci-2027 --tiers community,verified --index --out ci.key`;
  each prints its `[[key]]` entry.
  The keys must be in the release's `keys.toml`: installed H7s trust only
  the keys they were built with, and *Plugins publish* stops while the CI
  key is not in the latest stable H7's `keys.toml`.
- **Publishing.** *Plugins publish* (`.github/workflows/plugins-publish.yml`)
  runs after a merge to `staging` that touches `plugins/`, after *Tag
  release*, daily, and by hand. It signs new community and verified builds
  and the index, and pushes them to the `plugin-index` branch, which h7.adam.lol
  serves at `/plugins/`. A build whose services the latest stable H7 lacks
  waits for that H7 (the run after *Tag release* picks it up). A build
  waits too while no published, unyanked version matches one of its
  `[dependencies]`, and once one does, its H7 floor is raised to the
  lowest one among them. Every run sets these floors again, published
  builds included, so a yank can raise one and an unyank or a new
  dependency version can lower it back. A new build that needs a plugin
  removed from `registry.toml` is held so the removal's yank still goes
  out; one that needs a plugin never published there stops the run. A
  published build left with no installable dependency is listed in the
  run summary as broken, not yanked: yank it or publish the dependency.
  A plugin whose `registry.toml` entry sets `h7` (`"<0.6.0"` for one
  built on H7 0.5's services) has every build's H7 range narrowed to it,
  published builds included, so H7s outside it refuse to install it.
  A removed plugin whose folder is still in `plugins/` is skipped and
  listed in the run summary, so its yank still goes out; delete the
  folder. If it was never published, the run stops.
- **Counter-signing Official builds**, at each release or when the run
  summary lists official builds waiting (also those held for the next
  H7, so they go out with the release). Download `pending.json` from the
  run's `plugin-index` artifact, pack each listed plugin yourself
  (`h7-server plugin pack plugins/<name> --out builds`; packing is
  reproducible, so you sign what you built) with an h7-server built from
  the same `staging` commit as that run: another packer (a change to
  `pack.rs` or to its compression crate) can give another hash, and
  `countersign` then names the hash it got. Then
  `python devtools/plugins/sign_plugin.py countersign --pending pending.json --builds builds --keys server/plugins/host/src/packages/keys.toml --key-id release-2027 --key-file release.key --signatures plugins/signatures.toml`.
  Open a pull request with `plugins/signatures.toml`; the next run
  publishes the builds. `devtools/plugins/plugin-keys-setup.ps1 -Countersign
  -H7Server <path>` does all of this for the last good run (`-RunId` for
  another): it downloads `pending.json`, packs each build from that run's
  commit with the given h7-server, counter-signs with the key in
  `-KeyDir` and opens the pull request into `staging`. A held build that the packer later packs to
  another hash goes back to waiting, and the run summary says it was
  counter-signed for the old hash: counter-sign it again.
- **Revoking a version.** Add a `[[revoked]]` entry to
  `plugins/revoked.toml` (its header lists the keys) in a pull request
  into `staging`; CI checks it. The next run publishes `revoked.json`
  beside the index, signed with the CI key (`devtools/registry/revoke.py`),
  for H7 to read at start and every 6 hours (the server side is plugin
  API v3 task V4.6).
  Each new feed has a `seq` one higher than the last, and H7 refuses a
  lower one; a feed with no change goes out again after 2 days (so at
  least every 3 days, whatever time the daily run gets there), so it
  never passes its 7-day `expires`. After a full re-sign the feed starts
  again from the run's time in Unix seconds, which is above any `seq`
  before it.
- **Rotation and compromise.** List the next key in `keys.toml` before
  switching to it. Keep the old key listed while the published index or
  any published build uses it: every run checks what was published
  against this commit's `keys.toml`, so dropping a key that published
  builds still use stops all publishing (the run says which key). Old
  CI-signed builds keep their key; drop it only with a full re-sign.
  After a compromise, ship a point release that marks the key
  `revoked = true`, make a new one, and counter-sign or publish again:
  the job refuses a published index that no longer verifies, so clear the
  `plugin-index` branch for a full re-sign. A full re-sign starts a new
  index with only the version in each `plugins/<name>/`: every older
  version leaves the index, including ones users have installed or
  pinned. An Official build waits for counter-signing again only if its
  `signatures.toml` entry used the compromised key; entries signed with a
  key that is still trusted publish in the same run.

## Files

- `.github/workflows/ci.yml`: Rust, TUI, end-to-end and Python tests,
  actionlint, the plugin registry and its handler, and the `ci` gate.
  `.github/scripts/changes.py` decides which of them a change needs.
- `.github/workflows/build.yml`: release archives for every target, called
  by CI (on PRs only when a build input changed or the PR is labelled
  `build` or `preview`), by *Release*, by *Nightly* and by *Preview*.
- `.github/workflows/nightly.yml`: *Nightly* (scheduled, or manual); one
  `.github/workflows/nightly-branch.yml` run each for `staging` and `v2`.
- `.github/workflows/nightly-tests.yml`: *Nightly tests* (scheduled,
  manual, or called): the layer 2 suites, with
  `.github/scripts/nightly_plan.py`, `nightly_issue.py` and
  `check_ignores.py`.
- `.github/workflows/preview.yml`: *Preview* (pull requests labelled `preview`).
- `.github/workflows/prepare-release.yml`: *Prepare release* (manual).
- `.github/workflows/plugins-publish.yml`: *Plugins publish* (push to
  `staging` under `plugins/`, after *Tag release*, daily, or manual).
- `.github/workflows/tag-release.yml`: *Tag release* (push to `master`).
- `.github/workflows/release.yml`: *Release* (called by *Tag release*;
  manual for retries).
- `.github/scripts/release.py`: version arithmetic, the version files and
  `CHANGELOG.md` edits (`python3 .github/scripts/release.py --help`).
- `CHANGELOG.md`: written by *Prepare release*; add notes under
  `## [Unreleased]` by hand at any time and they go into the next release.
