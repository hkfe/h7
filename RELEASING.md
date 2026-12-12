# Releasing H7

## Branches

| Branch | Holds | Changes by |
| --- | --- | --- |
| `master` | Released code. The default branch. Every release is a tag on it. | Release PRs, hotfix PRs |
| `staging` | Integration: what the next release will contain. | Feature PRs, back-merge PRs |
| feature branches | One change each. | You |

```
feature/x ──PR──► staging ──"Release vX.Y.Z" PR──► master ──tag vX.Y.Z──► GitHub Release
                     ▲                                │
                     └────────"Back-merge vX.Y.Z" PR──┘
```

- Branch features from `staging` and open the PR into `staging`. CI (fmt,
  clippy, tests on Linux, Windows and macOS, for the parts the PR touches; see
  [CONTRIBUTING.md](CONTRIBUTING.md#ci)) must pass before it merges.
- Nothing reaches `master` except a release PR or a hotfix PR.
- The PR title becomes the CHANGELOG line, so write it for a reader of the
  changelog.

## Versions

H7 uses [Semantic Versioning](https://semver.org). The one place the version
lives is `[workspace.package] version` in the root `Cargo.toml`; every crate
inherits it (`version.workspace = true`) and `h7 --version` prints it. Do not
edit it by hand: the *Prepare release* workflow does.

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
   `master`, pick `bump` (or type an exact `version`), leave `from` on
   `staging`, and run it.

   It computes the version, bumps `Cargo.toml` and `Cargo.lock`, moves the
   `## [Unreleased]` notes in `CHANGELOG.md` into a new `## [X.Y.Z] - date`
   section together with the titles of the PRs merged since the last tag,
   commits that on `release/vX.Y.Z` and opens the PR **Release vX.Y.Z** into
   `master`. It also starts CI on that branch.
2. Review the PR. Edit `CHANGELOG.md` on the `release/vX.Y.Z` branch if the
   entry needs work (sort lines into *Added*, *Fixed*, ...; drop noise).
3. **Merge the PR** once CI is green. Use *Create a merge commit* (not rebase: rebasing would rewrite the
   commits and make `master` and `staging` diverge).

That is all. The push to `master` runs *Tag release*, which:

- tags the merge commit `vX.Y.Z` (annotated) because that version has no tag
  yet (any push to `master` whose version is already tagged does nothing);
- runs *Release*: checks that the tag matches the Cargo version and is on
  `master`, builds `h7` in release mode for `x86_64-pc-windows-msvc`,
  `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin` and `x86_64-apple-darwin`,
  packages `h7-vX.Y.Z-<target>.zip` (Windows) or `.tar.gz` (the rest) with
  `README.md`, `CHANGELOG.md` and the licence file if there is one, writes
  `SHA256SUMS` and publishes the GitHub Release `vX.Y.Z` (the CHANGELOG section
  followed by GitHub's generated notes);
- opens **Back-merge vX.Y.Z into staging** (branch `back-merge/vX.Y.Z`, cut
  from the release commit) so `staging` gets the version bump and the
  changelog. **Merge it with *Create a merge commit*** (never squash or rebase:
  `master` has to stay an ancestor of `staging`, or the next release PR
  conflicts). If it conflicts, resolve on the `back-merge/vX.Y.Z` branch.

Why the build runs inside *Tag release* rather than on a tag push: a tag pushed
with the workflow's `GITHUB_TOKEN` does not start other workflows, so a
`push: tags` trigger would never fire. *Tag release* therefore calls
`release.yml` as a reusable workflow. For the same reason the workflows start
CI themselves (`gh workflow run ci.yml`) on the branches they push. No personal
token or app is needed.

### The first release

`Cargo.toml` says `0.1.0` and nothing is tagged yet. To publish that as
`v0.1.0`, run *Prepare release* with `version` = `0.1.0` (allowed because the
current version has no tag). Otherwise a `minor` bump makes the first release
`v0.2.0`.

## Hotfixes

1. Branch from `master`, fix, open the PR into **`master`** (CI must pass) and
   merge it. Nothing is released yet: the version did not change.
2. **Actions → Prepare release** with `bump` = `patch` and `from` = `master`.
   Merge the **Release vX.Y.Z** PR it opens; the release happens as above.
3. Merge the **Back-merge** PR into `staging` (resolve conflicts on its branch
   if `staging` moved on).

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
2. Ship the fix as a new patch release through the hotfix steps: revert or fix
   on a branch from `master`, PR into `master`, *Prepare release* with
   `from` = `master`.

Only delete the **tag** too (`git push origin :refs/tags/vX.Y.Z`) if the
release must vanish entirely, and bump the version in the same go: while
`Cargo.toml` on `master` still says X.Y.Z and the tag is gone, the next push to
`master` tags and releases X.Y.Z again.

## Settings the repository owner must set

These live in GitHub, not in files, so the workflows cannot set them.

1. **Default branch**: *Settings → General → Default branch* = `master`.
   Workflows dispatched from the Actions tab and the release workflows read
   their files from it.
2. **Workflow permissions**: *Settings → Actions → General → Workflow
   permissions*:
   - *Read repository contents and packages permissions* is fine (each
     workflow asks for what it needs);
   - tick **Allow GitHub Actions to create and approve pull requests**
     (without it *Prepare release* and the back-merge cannot open PRs).
3. **Merge buttons**: *Settings → General → Pull Requests*: keep **Allow merge
   commits** enabled (needed for back-merges). Squash may stay on for feature
   PRs. Consider *Automatically delete head branches*.
4. **Protect `master` and `staging`**: *Settings → Rules → Rulesets → New
   branch ruleset* (or *Settings → Branches → Add branch protection rule*),
   one per branch or one targeting both:
   - *Restrict deletions*, *Block force pushes*;
   - *Require a pull request before merging* (approvals: 0 for a solo
     project, more for a team);
   - *Require status checks to pass*, with the single CI check **`ci-result`**
     (it appears in the picker after CI has run once on any branch). Do not
     require the individual jobs (`fmt and clippy`, `test (...)`,
     `actionlint`, `docs`): CI skips the ones a change does not need, and a
     required check that is skipped leaves the PR waiting. `ci-result` fails
     if any job failed or was cancelled and passes otherwise. If the old
     `check (ubuntu-latest)`, `check (windows-latest)`, `check (macos-latest)`
     checks are still required, remove them: those jobs no longer exist.
   - Do **not** add a bypass for GitHub Actions on these branches: the
     workflows never push to `master` or `staging`, only to `release/*` and
     `back-merge/*` branches and tags.

   On a **private** repository, branch protection and rulesets need GitHub
   Pro, Team or Enterprise; on GitHub Free they are not enforced. Without
   them, the flow above still works, it is just not enforced.
5. **Tags** (optional): a tag ruleset on `v*` restricting deletion and update
   protects published tags. If you add one that restricts *creation*, add
   *GitHub Actions* to its bypass list, or *Tag release* cannot push tags.

## Files

- `.github/workflows/ci.yml`: fmt, clippy, tests, actionlint, docs links; on
  pushes to `master` and `staging`, on every PR (only the jobs the change
  needs), and when started by the release workflows (everything: they use
  `gh workflow run`, and a dispatched run always runs every job).
- `.github/workflows/prepare-release.yml`: *Prepare release* (manual).
- `.github/workflows/tag-release.yml`: *Tag release* (push to `master`).
- `.github/workflows/release.yml`: *Release* (called by *Tag release*;
  manual for retries).
- `.github/scripts/check-md-links.sh`: relative-link check for Markdown (CI
  `docs` job).
- `.github/scripts/release.py`: version arithmetic, `Cargo.toml` and
  `CHANGELOG.md` edits (`python3 .github/scripts/release.py --help`).
- `CHANGELOG.md`: written by *Prepare release*; add notes under
  `## [Unreleased]` by hand at any time and they go into the next release.
