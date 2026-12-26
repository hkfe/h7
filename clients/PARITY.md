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

`tools/client_parity.py` reads every `server/services/schema/*.toml` and
lists these ids, sorted:

| Id | From | Notes |
|---|---|---|
| `node:<service key>.<NodeName>` | `[nodes.<NodeName>]` with `visibility = "replicated"` | Server-only nodes never reach a client and are left out. The ledger keeps the node's path and doc. |
| `call:<key>.<name>` | `[calls.<name>]` | |
| `remote:<key>.<name>` | `[remotes.<name>]` | Any direction. |
| `event:<key>.<name>` | `[events.<name>]` with `visibility = "replicated"` | Server-only events reach only plugins and are left out. |
| `option-kind:<value>` | each value of the `OptionKind` enum | How to draw an unknown kind is up to each client, so each says which kinds it draws. |
| `action:<key>.<name>` | `[actions.<name>]` (the action-id registry) | The shared action ids clients bind keys to. |

A file without `[service]` holds only shared errors and adds nothing. Two
files with the same service key fail the check.

## Marks

Every directory under `clients/` is a client (names starting with `.` and
`node_modules` are skipped), and each has `clients/<name>/parity.toml`:

```toml
# Client parity marks for the TUI.
[items]
"call:threads.send" = "supported"
"node:catalog.Model" = "gap: the model picker is not drawn yet"
"remote:threads.typing" = "no: the TUI shows no typing indicator"
```

Every ledger id gets exactly one of:

- `supported`: the client draws or uses it.
- `no: <reason>`: the client will not support it, and says why.
- `gap: <reason>`: the client should support it but does not yet.

The reason must not be empty. A client directory without `parity.toml`, an
unmarked id, a stale id (no longer in the ledger), any other value or a file
that does not parse fails CI. Put the reason in the mark itself: `fix` does
not keep comments inside `[items]`.

## Commands

```
python tools/client_parity.py ledger [--format toml|json]   # print the ledger
python tools/client_parity.py check                          # check every client
python tools/client_parity.py fix [--client NAME]            # sync the files with the ledger
```

`check` prints a tally per client (supported / no / gap) whenever the schema
parses, names the client, the id and the fix for each error, and exits 1 on
any error. `fix` rewrites every client's file (or only `--client NAME`'s),
creating missing ones. It keeps existing marks and the header comment, adds
unmarked ids as `gap: not triaged yet`, drops stale ids and sorts the keys.
It refuses a mark that is not a string. All commands take `--root`
(default: the repo root).

## When the schema changes

A PR that adds, renames or removes a replicated node or event, a call,
remote, action or Option kind value changes the ledger, so every client's `parity.toml` goes stale.
In the same PR, run:

```
python tools/client_parity.py fix
```

and commit the rewritten files. New items show up as
`gap: not triaged yet` in each client's file, so the gap is visible in
review; the client's owners turn them into `supported` or `no: <reason>`
when they triage them.

## No hard-coded choice lists

`python tools/choice_lint.py check` scans `clients/*/src` and `sdk/ts/src`
(not `sdk/ts/src/gen/`, tests or `node_modules`). It fails on literal
groups of strings (array literals, `new Set([...])`, object literal keys
and string unions) that list:

- efforts: 3 or more of `minimal low medium high xhigh max`;
- models: a model id (`claude-...`, `gpt-...`, `gemini-...`, `o3`, `opus`...)
  among 2 or more strings;
- permission modes: 2 or more modes, one of them other than `default`,
  `plan` or `auto`;
- slash commands: 2 or more `/name` strings.

Read them from the catalog through the `@h7/client` selectors
(`effortOptions(thread)`, `models()`, `commands(filter)`, `settings()`)
instead. A real exception takes `// choice-lint: allow <reason>` on the
group's first line or the line above; the reason is required. Known hits
are listed in `clients/choice-lint.toml` as `[[allow]]` entries (`file`,
`category`, `reason`); an entry that no longer matches only warns, so
delete it when the code goes.
