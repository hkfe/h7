# Parity ledger

Retired with the 0.5 server (H7 0.6.0 cutover): the plugins its rows were
tested on ran on the 0.5 server's Luau runtime, which is gone, so the
`parity` check (parity.yml and coverage.py) is gone too. `ledger.toml`
stays as the record of what the 0.5 default plugins did. The rest of
this file describes the gate as it was.

`ledger.toml` lists what the v1 default plugins do that v2 must keep
(spec §22.1). Each row is a behaviour: `given`, `when`, `then`, a
`status` (`open` or `done`) and the pull requests (`prs`) that covered it.
Rows marked `new = true` are v2 behaviour that v1 does not have.

## Ticking a row

1. Write an automated test for the row and name it in a comment line:
   `-- parity: P-GIT-01` (Luau), `// parity: P-GIT-01` (Rust, TypeScript)
   or `# parity: P-GIT-01` (Python, TOML). One comment may list several
   ids, separated by commas, and ends at a space or the end of the line
   (`P-GIT-01-x` names nothing). A marker inside a string (a multiline
   string, a template, a regular expression) or a block comment
   (`/* */`, `--[[ ]]`) does not count. Only
   comment lines in files that a CI job runs count:
   - Luau: `plugins/<plugin>/tests/*.spec.luau` (the luau job runs
     each plugin's `tests/` folder, not its subfolders, with
     `h7-server plugin-test`; `PLUGIN_DIRS` in `coverage.py` and the
     luau job's loop in `ci.yml` name the same folder). The ports (M8)
     switch the job to the v2 runner, which stages a plugin's
     dependencies;
   - TypeScript and JavaScript: `*.test.*`, `*_test.*`, `*.spec.*` and
     `*_spec.*` under `clients/tui/` (bun test);
   - Python: the files the python job's `unittest discover` runs find
     (`tools/`, `devtools/drift/`, `devtools/docs/`,
     `devtools/h7-snap/`, with their patterns; below the start folder,
     packages only);
   - TOML: the scenarios CI runs with h7-qa: `protocol/conformance/`
     and `qa/scenarios/smoke/`;
   - Rust, in a workspace crate: `tests/*.rs` and `tests/*/main.rs`
     with the modules they declare, the `#[cfg(test)] mod name { }`
     blocks of its other files, and the file of a
     `#[cfg(test)] mod name;` (such as `backend_tests.rs`), with the
     modules it declares. Only targets whose tests Cargo builds count:
     `autotests = false` (and `autobins`, `autolib`) stops it finding
     targets by path, and a target with `test = false`, `harness =
     false` or a `required-features` entry that is off runs none.

   The file (or Rust test module) must also hold a test case: `#[test]`
   (Rust), a `def test...` method of a class whose base is `TestCase`
   (an `async def test...` only in an `IsolatedAsyncioTestCase`, since
   a plain TestCase never awaits it) (Python), `test(` or `it(`
   (TypeScript) or `it(` (Luau), or a scenario with a step that sends a
   request or expects something, or an `assert.never`. A
   comment alone is not a test, nor is a skipped one (`#[ignore]`, a
   `#[cfg_attr(pred, ignore)]` whose pred holds, `@unittest.skip` on
   the class, a local base class or the method, a setUp or test that
   always calls `self.skipTest()`, `test.skip(`, `describe.skip(`, also
   split over lines), a class in `if __name__ == "__main__":` or under
   a constant false test (`if False:`), or a Rust test that a cfg removes from
   CI's test builds on every runner (Windows, Linux and macOS on
   arm64): a feature that is not one of the crate's default features is
   off, except `testkit` in `h7-core`, `h7-lua` and `h7-server` (the
   rust job tests with `--features h7-server/testkit`), and a `--cfg`
   name CI does not set is off. A cfg the gate cannot read (one
   on `target_has_atomic = "128"`, which differs between targets) counts
   as off, and a `#[cfg_attr(pred, cfg(...))]` counts as its cfg when
   pred holds. A bun conditional case
   (`test.if(c)`, `test.skipIf(c)`, `describe.todoIf(c)`) counts only
   with the literal that runs it, or in a `*.e2e.test.*` file: the e2e
   job runs those with `H7_SERVER` set and fails on any skip, while the
   tui job runs every file without it.
   A marker inside a skipped or removed case, or in the comment lines
   right above it, does not count either, even when the file has other
   cases.
2. In `ledger.toml`, set the row's `status = "done"` and add the pull
   request's number to `prs`.
3. Add a line to the pull request's description:
   `Parity: P-GIT-01, P-GIT-02`.

## The gate

The `parity` check (`.github/workflows/parity.yml`, required next to
`ci`) runs `coverage.py` on every change:

- The ledger must be well formed, and every `done` row needs a pull
  request and a test.
- Every row a pull request ticks must be `done` in its ledger, with the
  pull request's number in `prs`, and every row it marks `done` must be
  ticked.
- A pull request that deletes a file under an area's `v1` paths, empties
  it (a file left with only whitespace, or only comments and strings,
  counts as empty), turns it into a link, or renames it out of that
  area's `v1` paths, fails while that area has rows that are not `done`. Editing it in place
  (a port) is fine. A move between `v1` paths of the same area
  (once both are listed) is not a deletion; a move into another area's
  is.
- A branch merge (`v2` into `staging`, the weekly `staging` into `v2`
  sync, `release/*` into `master`, `back-merge/*` into `staging`, from
  this repository) brings
  rows that other pull requests ticked, so the two rules above about
  ticking do not apply to it (`coverage.py pr --merge`). The other rules
  do.
- The base branch's ledger counts too: its areas, `v1` paths and rows
  stay protected even if the pull request drops them. A row is never
  dropped, done or not, and a `done` row stays `done` and keeps the
  pull requests in its `prs` (its test must stay). While an area has rows that
  are not `done`, a pull request may not drop the area, one of its `v1`
  paths, or move one of its rows away; a finished area may drop its
  `v1` paths, down to `v1 = []`.
- Deletions and renames come from `git diff` against the base branch.
  Every event runs these rules: a pull request; a dispatch (how the
  release workflows start Parity on `release/*`, `back-merge/*` and
  `packages/*`) against the merge of its branch into its open pull
  request's base tip, as a pull request's merge commit; a push to
  `staging`, `master` or `v2` against the commit before the push (all
  the commits of a rebase merge), and a merge queue group against its
  base, as a branch merge.

The job reads the description when it starts. Parity runs on `edited`
events too, so editing the description starts a new Parity run (not a
new CI run), and the `parity` check waits for it.

Locally:

```sh
python qa/parity/coverage.py check
python qa/parity/coverage.py report
python -m unittest tools.test_parity
```

To check a branch the way the gate does, give `pr` the `--raw` diff
(`--name-status` has no blob ids, so it cannot see emptied files and
gives a warning), and the pull request's number with `--pr`. Write
both files as bytes: in PowerShell `>` writes UTF-16, and `git show
--output` only applies to diffs (it leaves a blob's file empty, so the
base ledger would protect nothing).

Compare the merge with the base, as the gate does, not your branch
with the base tip: files and rows that the base gained after you
branched would show up as deleted or dropped. The base is your pull
request's base branch: `v2` for M1-M9 work (where rows are ticked),
`staging` for the rest. Merge it into your branch first, or check a
scratch merge (`git switch --detach` then `git merge origin/<base>`,
and switch back after). When the base has no ledger yet, the base
ledger file is left empty, which reads as no rows. These lines work in
both shells (shown for `v2`; put your base in all three places):

```sh
git fetch origin
git merge origin/v2
git diff --raw --no-abbrev -z -M --diff-filter=DRTM --output diff.bin origin/v2 HEAD
python -c "import subprocess; open('base-ledger.toml', 'wb').write(subprocess.run(['git', 'show', 'origin/v2:qa/parity/ledger.toml'], capture_output=True).stdout)"
python qa/parity/coverage.py pr --body body.md --diff diff.bin --base-ledger base-ledger.toml --pr 123
```
