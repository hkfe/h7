# AGENTS.md

Rules for coding agents working in this repository.

- Read [.github/CONTRIBUTING.md](.github/CONTRIBUTING.md) first: the layout, how to build
  and test, and how pull requests work. [docs/contributing/releasing.md](docs/contributing/releasing.md) has
  the branches and releases.
- **The gate is GitHub `ci`** (Linux and Windows): push, then read the
  checks. Never build or test with cargo on the local machine
  (`cargo fmt` and `cargo metadata` are fine). The devbox is
  for the owner's manual testing only. Read
  [docs/contributing/testing.md](docs/contributing/testing.md) before you
  write or change a test.
- Tests never run the real `claude`: 0.6 tests use `fake_backend`, 0.5
  tests use `fake-claude`. They never
  touch `~/.h7` or a running server: each uses its own temporary `H7_HOME`.
- Never kill processes by name. Stop only processes you started, by pid,
  or with `h7 stop` against the home you started.
- Keep Windows, Linux and macOS at parity.
- `server/` never imports `clients/` or
  `devtools/` (`python devtools/scripts/check-deps.py`).
- Small pull requests, one change each. The description's `## Changelog`
  block is the changelog entry (a bold product line and a sentence or two,
  optional `Technical:`/`Upgrading:`/`Group:` lines, or `none`); without
  it the title is. Add one `type:` label and the `area:` labels it touches.
- Branch from `staging` and open pull requests into `staging`. Merge them
  with **Create a merge commit** (`gh pr merge --merge`); the `staging`
  and `master` rulesets refuse rebase and squash merges.
- Never force-push `staging` or `master`, and never rewrite published
  history.
- **Co-author: h7-agent.** Every commit message and pull request
  description an agent makes here ends with this line, after a blank
  line, exactly, and no other attribution:

      Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>

  No other `Co-Authored-By` lines, no "Generated with" lines, and no
  mention of AI tools or assistants in commit messages or pull request
  titles and bodies. The `PR hygiene` workflow warns when an agent's pull
  request misses the line (`.github/scripts/coauthor_check.py`).
  Exception: H7 Dispatch runs (`plugins/dispatch`) follow their
  own prompt, which adds no `Co-Authored-By` line.
- Skills for this repository's tools (QA, protocol changes, releases) are
  in `.claude/skills/`; follow the one that fits the task.
