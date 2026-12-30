# Pull request titles

Every pull request title in H7 has the same shape, so the list of pull
requests reads as a change log. A reader must know from the title alone
which part of H7 changes and what the change does.

## Format

```
(area/sub): Summary (n/m)
```

- `(area/sub)` is the scope in parentheses: the part of the tree that the
  pull request changes. Use lower case. Take it from the table below.
- `: ` is one colon and one space, after the closing parenthesis.
- `Summary` starts with an approved verb in the imperative ("Add", not
  "Adds" or "Added"), then says what changes.
- `(n/m)` is only for a stack. See [Stacks](#stacks).
- `(do not merge)` goes at the end of a title for a throwaway or on-hold
  pull request. Nothing comes after it.

Examples:

```
(server/store): Test catch-up across eviction and reopen
(backends/claude): Add the Claude parser from 0.5
(clients/tui): Show the server's refusal text as sent
(infra/devboxes): Stop the devbox after 5 minutes idle
(ci): Run the upgrade smoke only on PRs into staging and master
```

## Scopes

Use the path of the code, with `server/` dropped for families that have
many members (`backends/`, `services/`). If one pull request changes two
scopes, use the scope of the main change. If no scope is correct, use the
top-level area alone (for example `(server)` or `(docs)`).

| Scope | Path |
| --- | --- |
| `server/kernel` | `server/kernel` |
| `server/store` | `server/store` |
| `server/wire` | `server/wire` |
| `server/gateway` | `server/gateway` |
| `server/statetree` | `server/statetree` |
| `server/identity` | `server/identity` |
| `server/warden` | `server/warden` |
| `server/config` | `server/config` |
| `server/errors` | `server/errors` |
| `server/trace` | `server/trace` |
| `server/plugins` | the 0.6 plugin runtime (Luau VM, bridge, loader) |
| `server/commands` | the commands system and the 0.6 server binary |
| `devtools/lints` | the core lints (`h7-lints`) |
| `server/discord` | `server/discord` (Discord Rich Presence) |
| `server/notify` | `server/notify` (desktop notifications) |
| `services/host` | the services host |
| `services/gen` | `server/services/gen` |
| `services/schema` | `server/services/schema` |
| `services/<name>` | one service, for example `services/history` |
| `backends/claude` | `server/backends/claude` |
| `backends/codex` | `server/backends/codex` |
| `backends/acp` | `server/backends/acp` |
| `backends/api` | `server/backends/api` |
| `backends/contract` | `server/backends/contract`, and changes to all backends |
| `clients/tui` | `clients/tui` |
| `clients/desktop` | `clients/desktop` |
| `sdk/ts` | `sdk/ts` |
| `protocol/<sub>` | `clients/desktop/protocol/rust`, `clients/desktop/protocol/client` (the 0.5 protocol) |
| `plugins/<name>` | one bundled or example plugin under `plugins/` |
| `parity` | client parity: ledger, checks, lint, `devtools/qa/parity` |
| `tests/e2e` | the end-to-end scenarios, `devtools/e2e` |
| `tests/support` | the dev-only test helpers, `devtools/test-support` |
| `tests/fuzz` | `devtools/fuzz`, `devtools/h7-fuzz-targets` |
| `tests/chaos` | wire fault injection, `devtools/wire-chaos` and its suites |
| `tests/bench` | criterion benches, `devtools/bench/` |
| `tests/rules` | the test rules and their checks |
| `tests/coverage` | coverage scripts and reports |
| `qa` | `devtools/qa/` |
| `devtools/<sub>` | other tools under `devtools/` |
| `infra/devboxes` | `infra/devboxes`, `tools/devbox` (`infra/devboxes/<name>` for one deployment) |
| `packaging/<sub>` | `packaging/h7up`, `packaging/h7pkg`, `packaging/install` and the other folders under `packaging/` |
| `packaging` | `packaging/` as a whole, `HomebrewFormula/`, `install.py` |
| `ci` | `.github/` (use `ci/zones`, `ci/nightly`, `ci/release` for those parts) |
| `docs` | `docs/`, `README.md`, `.github/CONTRIBUTING.md` (use `docs/guide` and so on for a sub-folder) |
| `spec` | the design spec |
| `plans` | implementation plans under `docs/superpowers/plans` |
| `site` | `site/` (`site/api/`: its Vercel functions, `site/tests/`: their tests, `site/vercel.json`) |
| `repo` | `CODEOWNERS`, templates, repo settings |

When a new top-level folder or crate family comes, add its scope here in
the same pull request.

## Summary wording

The summary follows the rules of ASD-STE100 Simplified Technical English.

1. Start with one approved verb, in the imperative.
2. Use one verb for one meaning. Use each word with one meaning only.
3. Write in the active voice and the present tense.
4. Say what the change does, not how you did it or why you did it. The
   body gives the reason.
5. Name the thing that changes: the type, the command, the file, the test.
6. Do not use vague words: improve, enhance, various, misc, stuff, tweak,
   cleanup, handle, refactor, polish, WIP.
7. Use one change per title. If you need "and" more than one time, split
   the pull request.
8. Do not put issue numbers, plan numbers or task numbers in the title.
   Put them in the body ("Plan 7 Task 23", "Fixes #1209").
9. Do not end with a full stop. Do not use semicolons or dashes as
   punctuation.
10. Use an upper-case letter only for the first word and for names.

### Approved verbs

| Verb | Use it to |
| --- | --- |
| Add | put in a new thing (feature, test, file, check) |
| Remove | take out a thing |
| Fix | make a wrong behaviour correct |
| Change | make a behaviour different, on purpose |
| Move | put a thing in a different location |
| Rename | give a thing a different name |
| Split | make one thing into two or more |
| Make | cause a thing to have a property ("Make store tests use a paused clock") |
| Use | start to use a thing in place of another |
| Stop | cause a thing to not occur again |
| Allow | let a thing occur that was refused |
| Prevent | refuse a thing that could occur |
| Update | change a version or a copy to a newer one |
| Document | write documentation |
| Test | add tests only, no change to the code |
| Show | cause a thing to be seen in a client |
| Run | cause a job, a test set or a tool to start |
| Merge | join one branch into another (merge pull requests only) |
| Release | make a version (release pull requests only) |
| Revert | undo an earlier pull request |

### Length

- The full title, with the parentheses, is 72 characters or fewer. 50 to 60 is best.
- The summary has 12 words or fewer.

## Stacks

A stack is a chain of pull requests where each one uses the branch of the
one before it, or must merge after it.

- Put `(n/m)` at the end of each title in the stack. `n` is the place of
  the pull request in the merge order. `m` is the number of steps.
- Use the same scope and the same words for the subject on every step,
  so the stack reads as one list.
- Two pull requests that can merge in either order after the same base
  have the same `n`.
- When the stack grows, change `m` in all the titles.
- Name the base pull request in the body ("Builds on #1298").

```
(server/store): Add log compaction (1/3)
(server/store): Use log compaction in the facade (2/3)
(server/store): Test log compaction across crashes (3/3)
```

## Release and merge pull requests

The release workflows make these titles. Do not change them: the labeler
reads `Release` at the start of a title.

| Pull request | Title |
| --- | --- |
| staging into master | `Release v0.6.0` |
| master back into staging after a release | `Back-merge v0.6.0 into staging` |

Merge pull requests that people open use the `(merge)` scope:

| Pull request | Title |
| --- | --- |
| staging into core-0.6 | `(merge): Merge staging into core-0.6` |
| core-0.6 into staging | `(merge): Merge core-0.6 into staging for v0.6.0` |
| a hotfix | `(<scope>): Fix <what> (hotfix)` |

## Examples from H7

| Bad | Good |
| --- | --- |
| `Services: history (Plan 7 Task 23)` | `(services/history): Add the history service` |
| `Kernel: timers (Plan 1B Task 7)` | `(server/kernel): Add actor timers` |
| `Wire: fuzz the framing, bound what a length prefix can allocate` | `(server/wire): Prevent large allocations from a length prefix` |
| `Store: log tests on a paused clock, and a dropped store frees its lock` | split it, or `(server/store): Make log tests use a paused clock` |
| `TUI: show the server's refusal text as sent` | `(clients/tui): Show the server's refusal text as sent` |
| `Client parity: ledger, check and fix, TUI parity.toml` | `(parity): Add the parity ledger and its check` |
| `nextest: CI profiles report slow tests, never stop them` | `(ci): Stop nextest from ending slow tests in CI` |
| `Devbox: stop after 5 minutes idle` | `(infra/devboxes): Stop the devbox after 5 minutes idle` |
| `Throwaway: run #1260's secret nightly tests once (do not merge)` | `(ci/nightly): Run the secret tests once (do not merge)` |

What is wrong with the bad titles:

- The scope is a free word ("Services", "Client parity", "nextest"), so
  the same area has many names.
- There is no verb, or the verb is in the wrong form.
- Plan and issue numbers fill the title and tell the reader nothing.
- Two or three changes are in one title.
