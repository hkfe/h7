# Client parity

## The rule

The server owns every list. Clients only draw what the server sends: models,
effort, modes, commands and settings come from the catalog in the state tree,
and all user-visible wording (labels, help, reasons) comes from the server.
No client keeps its own copy of a list, and no logic lives in one client
alone (it goes in `@h7/client`, `sdk/ts`).

So that no client falls behind silently, the schema produces a **ledger** of
everything a client can draw or send, and every client marks each item.

## The ledger

`devtools/qa/parity/client_parity.py` reads every `server/services/schema/*.toml` and
lists these ids, sorted:

| Id | From | Notes |
|---|---|---|
| `node:<service key>.<NodeName>` | `[nodes.<NodeName>]` with `visibility = "replicated"` | Server-only nodes never reach a client and are left out. The ledger keeps the node's path and doc. |
| `call:<key>.<name>` | `[calls.<name>]` | |
| `remote:<key>.<name>` | `[remotes.<name>]` | Any direction. |
| `event:<key>.<name>` | `[events.<name>]` with `visibility = "replicated"` | Server-only events reach only plugins and are left out. |
| `option-kind:<value>` | each value of the `OptionKind` enum | How to draw an unknown kind is up to each client, so each says which kinds it draws. |
| `action:<key>.<name>` | `[actions.<name>]` (the action-id registry) | The shared action ids clients bind keys to. |
| `panel:<value>`, `ui:<value>`, `slot:<value>`, `motion:<value>` | each value of `PanelElementKind`, `UiComponent`, `UiSlot`, `UiMotion` | Plugin UI pieces every client draws. |
| `prop:<key>.<Node>.<prop>` | each replicated property of a replicated node | The ledger is per property (contract spec 10). |
| `intent:<value>` | each value of `IntentKind` | Every client does every intent kind (contract spec 5.6). |
| `enum:<key>.<Enum>.<value>` | each value of every other enum | Every closed set is an enum (contract spec 6.1). |

A file without `[service]` holds only shared errors and adds nothing. Two
files with the same service key fail the check.

## Marks

Every directory under `clients/` is a client (names starting with `.` and
`node_modules` are skipped), and each has `clients/<name>/parity.toml`.
`clients/desktop` is left out: `check` does not read its file and `fix` does
not write it until the desktop contract proposal lands.

Each file looks like this:

```toml
# Client parity marks for the TUI.
[items]
"call:commands.run" = "supported: command.handled"
"node:catalog.Model" = "gap until 2027-03-31: the model picker is not drawn yet"
"remote:threads.typing" = "no: the TUI shows no typing indicator"
```

Every ledger id gets exactly one of:

- `supported: <scenario id>[, <scenario id>...]`: the client draws or uses
  it, and passes these conformance scenarios, which cover it (below).
- `no: <reason>`: the client will not support it, and says why.
- `gap until <YYYY-MM-DD>: <reason>`: the client should support it but does
  not yet, allowed until that date.
- `gap: <reason>`: the same with no date; the release check refuses it.

The reason must not be empty. A bare `supported` fails: parity is tested
behaviour, not a claim.

## Conformance scenarios

`sdk/ts/conformance/` holds the scenarios every client runs (contract spec
10). Each `scenarios/<id>.json` is a recorded gateway stream plus what must
come of it: the SDK models' outputs, each intent done or declined with an
allowed reason, each command settled as the router says, and the words and
views the window shows. Its `covers` lists the ledger ids it backs.
`runner.ts` replays a scenario to a reference client and to the client
under test, which plugs in through a `ConformanceAdapter` (its real port and
`IntentSurface`). Each client has a `conformance.test.ts` that runs every
scenario (the TUI's is `clients/tui/test/conformance.test.ts`).

`check` fails when a `supported` names a scenario that does not exist or
does not cover the item, and when a scenario covers an id that is not in the
ledger.

## The release check

`python devtools/qa/parity/client_parity.py check --release` (CI runs it on
pull requests into `master`, on `release/` branches and on `master`) also fails on `gap: not triaged yet`, on a gap
with no date and on a gap past its date. Plain `check` only warns about a gap
past its date. A client directory without `parity.toml`, an
unmarked id, a stale id (no longer in the ledger), any other value or a file
that does not parse fails CI. Put the reason in the mark itself: `fix` does
not keep comments inside `[items]`.

## Commands

```
python devtools/qa/parity/client_parity.py ledger [--format toml|json]   # print the ledger
python devtools/qa/parity/client_parity.py check [--release]              # check every client
python devtools/qa/parity/client_parity.py fix [--client NAME]            # sync the files with the ledger
```

`check` prints a tally per client (supported / no / gap) whenever the schema
parses, names the client, the id and the fix for each error, and exits 1 on
any error. `fix` rewrites every client's file (or only `--client NAME`'s),
creating missing ones. It keeps existing marks and the header comment, adds
unmarked ids as `gap: not triaged yet`, drops stale ids and sorts the keys.
It refuses a mark that is not a string. All commands take `--root`
(default: the repo root).

## When the schema changes

A PR that adds, renames or removes a replicated node, prop or event, a
call, remote, action or enum value changes the ledger, so every client's `parity.toml` goes stale.
In the same PR, run:

```
python devtools/qa/parity/client_parity.py fix
```

and commit the rewritten files. New items show up as
`gap: not triaged yet` in each client's file, so the gap is visible in
review; the client's owners turn them into `supported: <scenario id>`,
`no: <reason>` or a dated gap when they triage them.

## No hard-coded choice lists

`python devtools/qa/parity/choice_lint.py check` scans the `.ts`, `.tsx`, `.mts`, `.cts`,
`.js`, `.jsx`, `.mjs` and `.cjs` files in `clients/*/src` and `sdk/ts/src`
(not `sdk/ts/src/gen/`, tests, `__tests__` or `node_modules`). Code outside
`src` (mocks, scripts, snapshot scenes) is not scanned, so keep client code
in `src`. It fails on literal groups of strings that list choices. A group
is:

- the string items of an array literal (also in `new Set([...])` and
  `new Map([...])`), plus the first string of each child array (Map or
  tuple entries) and the `value`, `id` or `name` string of each child
  object (lists shaped like the catalog's Choice or Command);
- the keys of an object literal (quoted or bare, so label maps count);
- a string union (`"a" | "b"`);
- the string `case` labels of one `switch` block.

A group fails when it lists:

- efforts: 3 or more of `minimal low medium high xhigh max`;
- models: a model id (`claude-...`, `gpt-...`, `gemini-...`, `o3`, `opus`...)
  among 2 or more strings;
- permission modes: 2 or more modes, one of them other than `default`,
  `plan` or `auto`. This covers Claude's modes and Codex's approval
  policies and sandbox modes (`on-request`, `read-only`,
  `danger-full-access`, `workspaceWrite`...);
- commands: 2 or more `/name` strings with a known command name among
  them, or 3 or more known command names without the slash (`help`,
  `model`, `clear`, `compact`...; not object keys). Routes such as
  `["/settings", "/threads"]` pass.

Read them from the catalog through the `@h7/client` selectors
(`effortOptions(thread)`, `models()`, `commands(filter)`, `settings()`)
instead.

The lint does not see equality chains (`m === "plan" || m === "dontAsk"`)
or lists built at run time; reviewers must catch those. It also flags some
lists that are not catalog choices, such as `type Risk = "low" | "medium" |
"high"`: escape them.

A real exception takes `// choice-lint: allow <reason>` on the group's
first line, or alone on the line above; the reason is required, and an
escape that suppresses nothing warns. Known hits are listed in
`clients/choice-lint.toml` as `[[allow]]` entries (`file`, `category`,
`reason` and, if you can, `values`: an entry with `values` covers only the
group with exactly those values, so a new list in the same file still
fails). An entry that no longer matches only warns, so delete it when the
code goes.
