# Parity ledger

`ledger.toml` lists what the v1 default plugins do that v2 must keep
(spec §22.1). Each row is a behaviour: `given`, `when`, `then`, a
`status` (`open` or `done`) and the pull requests (`prs`) that covered it.
Rows marked `new = true` are v2 behaviour that v1 does not have.

## Ticking a row

1. Write an automated test for the row and name it in a comment line:
   `-- parity: P-GIT-01` (Luau), `// parity: P-GIT-01` (Rust, TypeScript)
   or `# parity: P-GIT-01` (Python, TOML). One comment may list several
   ids, separated by commas. A marker inside a string (a multiline
   string, a template) does not count. Only comment lines in files that
   a test runner runs count:
   - Luau: `tests/*.spec.luau` (the plugin test runner, which runs a
     plugin's `tests/` folder but not its subfolders);
   - TypeScript and JavaScript: `*.test.*`, `*_test.*`, `*.spec.*` and
     `*_spec.*` (bun test);
   - Python: `test*.py` (unittest);
   - TOML: the scenarios CI runs with h7-qa: `protocol/conformance/`
     and `qa/scenarios/smoke/`;
   - Rust: a crate's `tests/` folder, the `#[cfg(test)] mod name { }`
     blocks of its other files, and the file of a
     `#[cfg(test)] mod name;` (such as `backend_tests.rs`), with the
     modules it declares.
2. In `ledger.toml`, set the row's `status = "done"` and add the pull
   request's number to `prs`.
3. Add a line to the pull request's description:
   `Parity: P-GIT-01, P-GIT-02`.

## The gate

The `parity` job in `.github/workflows/ci.yml` runs
`coverage.py` on every change:

- The ledger must be well formed, and every `done` row needs a pull
  request and a test.
- Every row a pull request ticks must be `done` in its ledger, with the
  pull request's number in `prs`, and every row it marks `done` must be
  ticked.
- A pull request that deletes a file under an area's `v1` paths, or
  renames it out of that area's `v1` paths, fails while that area has
  rows that are not `done`. A move between `v1` paths of the same area
  (once both are listed) is not a deletion; a move into another area's
  is.
- A branch merge (`v2` into `staging`, a release or back-merge) brings
  rows that other pull requests ticked, so the two rules above about
  ticking do not apply to it (`coverage.py pr --merge`). The other rules
  do.
- The base branch's ledger counts too: its areas, `v1` paths and rows
  stay protected even if the pull request drops them. While an area has
  rows that are not `done`, a pull request may not drop the area, one of
  its `v1` paths or one of its rows.
- Deletions and renames come from `git diff` against the base branch.

The job reads the description when it starts. CI runs on `edited`
events too, so editing the description starts a new run, and the
required `ci` check waits for it.

Locally:

```sh
python qa/parity/coverage.py check
python qa/parity/coverage.py report
python -m unittest tools.test_parity
```
