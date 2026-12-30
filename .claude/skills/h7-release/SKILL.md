---
name: h7-release
description: Cut an H7 release (staging to master, tag, GitHub Release) or a patch release, following docs/contributing/releasing.md. Use when asked to release, prepare a release, ship a version, or do a hotfix.
---

# h7-release

The steps are in `docs/contributing/releasing.md`; this is how an agent runs them. Release
only when the owner asked for it.

## Rules

- Never push to `staging` or `master`, never force-push, never rewrite
  history. Changes reach them through pull requests merged with
  `gh pr merge N --merge` (a merge commit), and only when the required
  `ci` check is green. Never use an admin bypass.
- Never delete or retag a published release (`docs/contributing/releasing.md`, "Undoing a
  bad release" is the owner's call).
- Commits and pull requests end with the h7-agent co-author line and no
  other attribution (AGENTS.md).
- No console windows and no browsers: use `gh` only.

## A release from staging

1. Staging is green: the last `CI` run on `staging` passed
   (`gh run list --workflow ci.yml --branch staging --limit 1`).
2. Pick the bump. `patch` is for fixes only: if anything labelled
   `type:feature` merged since the last tag, it is `minor` (before 1.0.0,
   breaking changes are `minor` too). Check with
   `gh pr list --base staging --state merged --search "merged:>DATE" --json number,title,labels`,
   where DATE is the last tag's date (`git log -1 --format=%cI vX.Y.Z`).
3. Run it:
   `gh workflow run prepare-release.yml --ref staging -f bump=<patch|minor> -f from=staging`
   (or `-f version=X.Y.Z` for an exact one, `X.Y.Z-rc.N` for a
   pre-release).
4. Find the **Release vX.Y.Z** pull request it opens into `master`. Read its
   `CHANGELOG.md` section against the labels: every merged feature and fix
   is there under the right heading, noise is dropped. Fix it on the
   `release/vX.Y.Z` branch if needed.
5. When its `ci` is green, merge it with `gh pr merge N --merge`. *Tag
   release* then tags, builds and publishes, and opens **Back-merge vX.Y.Z
   into staging**.
6. Watch *Tag release* and *Release* (`gh run list --limit 5`). When the
   back-merge pull request's `ci` is green, merge it with `--merge`.

## A patch release (hotfix)

Fixes only. Branch from `master`, open the fix into `master`, merge it
when green, then run *Prepare release* with `-f bump=patch -f from=master`
and continue from step 4. Across the v0.3 source move, follow
"Back-merges across the move" in `docs/contributing/releasing.md`.

## Report

Report to the owner: the version, the release pull request, the GitHub
Release link (`gh release view vX.Y.Z --json url`), the back-merge pull
request, and anything that failed.
