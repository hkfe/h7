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
| `option-kind:<value>` | each value of the `OptionKind` enum | How to draw an unknown kind is up to each client, so each says which kinds it draws. |
| `action:<key>.<name>` | `[actions.<name>]` (the action-id registry) | The shared action ids clients bind keys to. |

A file without `[service]` holds only shared errors and adds nothing.

## Marks

Each client has `clients/<name>/parity.toml`:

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

The reason must not be empty. An unmarked id, a stale id (no longer in the
ledger), any other value or a file that does not parse fails CI.

## Commands

```
python tools/client_parity.py ledger [--format toml|json]   # print the ledger
python tools/client_parity.py check                          # check every clients/*/parity.toml
python tools/client_parity.py fix [--client NAME]            # sync the files with the ledger
```

`check` prints a tally per client (supported / no / gap) every time, names the
client, the id and the fix for each error, and exits 1 on any error. `fix`
keeps existing marks and the header comment, adds unmarked ids as
`gap: not triaged yet`, drops stale ids and sorts the keys. With `--client`
it creates the file if it does not exist yet. All commands take `--root`
(default: the repo root).

## When the schema changes

A PR that adds, renames or removes a replicated node, call, remote, action or
Option kind value changes the ledger, so every client's `parity.toml` goes stale.
In the same PR, run:

```
python tools/client_parity.py fix
```

and commit the rewritten files. New items show up as
`gap: not triaged yet` in each client's file, so the gap is visible in
review; the client's owners turn them into `supported` or `no: <reason>`
when they triage them.

## The choice lint

The choice lint (`tools/choice_lint.py`) and its `// choice-lint: allow <reason>` escape are described here once it lands.
