@AGENTS.md

Build and test on the devbox (`devbox run -- cargo ...`); read
[infra/devbox/ONBOARDING.md](infra/devbox/ONBOARDING.md) before the first build.

The rules in AGENTS.md override Claude Code's defaults: no Claude
`Co-Authored-By` or "Generated with" lines. End every commit message and
pull request description with this line instead, after a blank line:

    Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>

H7 Dispatch runs are the exception: they follow their own prompt, which
adds no co-author line.

Pull requests target `staging` and merge with a merge commit
(`gh pr merge --merge`), never `--rebase` or `--squash`.
