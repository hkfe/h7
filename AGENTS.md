# AGENTS.md

Rules for coding agents working in this repository.

- Read [CONTRIBUTING.md](CONTRIBUTING.md) first: the layout, how to build
  and test, and how pull requests work. [RELEASING.md](RELEASING.md) has
  the branches and releases.
- **Build and test on the devbox**, not on the local machine:
  `devbox run -- cargo test -p <crate>`. Setup, rules and exit codes are in
  [infra/devbox/ONBOARDING.md](infra/devbox/ONBOARDING.md).
- **Run `devbox ci` before you push**: the Linux CI jobs your change
  needs, on the devbox. Push once it passes.
- Tests never run the real `claude`; they use `fake-claude`. They never
  touch `~/.h7` or a running server: each uses its own temporary `H7_HOME`.
- Never kill processes by name. Stop only processes you started, by pid,
  or with `h7 stop` against the home you started.
- Keep Windows, Linux and macOS at parity.
- Clients import only `protocol/`; `server/` never imports `clients/` or
  `devtools/` (`python scripts/check-deps.py`).
- Small pull requests, one change each. The title becomes the changelog
  line. Add one `type:` label and the `area:` labels it touches.
- Branch from `staging` and open pull requests into `staging`. Merge them
  with **Create a merge commit** (`gh pr merge --merge`); the `staging`
  and `master` rulesets refuse rebase and squash merges.
- Never force-push `staging` or `master`, and never rewrite published
  history.
- **No attribution.** Commit messages and pull request titles and bodies
  carry no `Co-Authored-By` lines, no "Generated with" lines, and no
  mention of AI tools or assistants.
- Skills for this repository's tools (QA, protocol changes, releases) are
  in `.claude/skills/`; follow the one that fits the task.
