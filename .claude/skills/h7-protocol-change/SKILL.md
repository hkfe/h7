---
name: h7-protocol-change
description: Change what goes over H7 0.6's wire (the service schema in server/services/schema) without breaking older or newer clients. Use for any new or changed call, event, node, prop, type, enum, error or action, or when a client needs data the server does not send yet.
---

# h7-protocol-change

On 0.6 the wire is the service schema: `server/services/schema/*.toml`
(format: `server/services/schema/README.md`). The generator
(`h7-services-gen`) turns it into the Rust types, the TS SDK
(`sdk/ts/src/gen`) and `fields.lock`. Clients draw only what the server
sends (`clients/PARITY.md`), so a client that needs new data gets it from
the schema, never from its own copy.

## Rules

- No local cargo or nix builds: CI is the gate. `cargo fmt`, python, bun and
  tsc are fine.
- Commits and pull requests end with the h7-agent co-author line and no
  other attribution (AGENTS.md).
- Never edit generated files by hand: `sdk/ts/src/gen`, `fields.lock`,
  `schema.json` and the goldens come from the regen workflow.

## Decide the shape

- **Data a client shows** goes in the state tree: a `[nodes.<Name>]` prop
  (`tree.toml`, `catalog.toml`, `plugins.toml`), `visibility = "replicated"`,
  set by a deriver from log entries. A deriver reads only the entry, never
  the tree or the clock (`Tx` has `set` and `add`). Bump the deriver's
  `RULES` (for threads, `server/threads/src/derive.rs`) when what it
  derives changes. A counter that only grows can be a `coalesce = true` prop
  added with `tx.add`.
- **What happened in a thread** is a field on a `[events.<name>]` log
  record (`thread.toml`), filled where the record is encoded: the
  backend's mapper or `SchemaCodec` in `server/backends/services`.
- **Something a client asks for** is a `[calls.<name>]` with `requires`
  (the grant facts the Warden checks) and its `errors`.
- **A user setting** is a catalog Option: a builtin one in
  `server/h7-server/src/systems/services.rs` `builtins()`, or a plugin's.
- **Wording** (labels, help, reasons, `why`) comes from the server.

## Compatibility

- A field added to a message already in `fields.lock` must be optional
  (`T?`, a list or a map), so an older peer reads the rest. A field number
  is never reused; a type changes only from `T` to `T?`.
- Take the next free number after the one in `core-0.6` (check the branch
  you merge into: another PR may have taken it; renumber before it merges).
- Additive changes bump the service's `version` minor (`1.0.0` to
  `1.1.0`). A major bump changes the `<key>.v<major>` capability and old
  clients are refused (`h7/wire_version`): only on the owner's word.
- Doc the field with what an unset value means (`unset before 1.1`,
  `unset until a turn reported it`).

## Checklist

1. The schema TOML (and its `version`), with docs.
2. The server side that fills it: deriver, codec, mapper or service. For a
   backend fact, keep the `TurnEnded`/event contract in
   `server/backends/contract` documented.
3. Tests for the rule, not the shape (`docs/contributing/testing.md`,
   TESTING-RULES): a deriver test in the crate's `tests/it/` (one test
   binary per crate: add the file as a `mod` in `tests/it/main.rs`, never a
   new `tests/*.rs`), schema checks in `server/services/api/tests/it/`.
4. Open the pull request with the `regen` label (or
   `gh workflow run regen.yml -R hkfe/h7 --ref core-0.6 -f pr=N`). It
   commits `fields.lock`, `schema.json`, the goldens and `sdk/ts/src/gen`
   to the branch and removes the label. A push after it does not rerun it:
   label again or dispatch again. A merge of `core-0.6` that conflicts in a
   generated file: take either side and regenerate.
5. Clients: the TUI reads the new data through `@h7/client` (log entries in
   `clients/tui/src/connection/sdk/decode.ts`, tree props in
   `sdk/model.ts` and `SdkServer`, new client types in
   `src/connection/port.ts`). Locally, `clients/tui/node_modules/@h7/client`
   is a copy: copy `sdk/ts` over it after regen to typecheck.
6. Parity: `python devtools/qa/parity/client_parity.py check` (CI's `client-parity` job).
   A new call, event, node, replicated prop, enum value, intent kind, option
   kind, ui component or slot is a new ledger item:
   `python devtools/qa/parity/client_parity.py fix --client tui` adds the rows
   (never for `desktop`, which its owner keeps); mark each
   `supported: <scenario id>` (a conformance scenario in
   `sdk/ts/conformance/scenarios/` that covers it and the client passes),
   `no: <reason>` or `gap until <YYYY-MM-DD>: <reason>` in
   `clients/<client>/parity.toml`. The release check
   (`client_parity.py check --release`) fails on an untriaged, undated or
   expired gap.
7. UI changes: snap scenes and baselines (the `h7-snap` skill).

Examples: #1645 (a `ToolView` field on `thread.tool_call`, filled by the
codec), #1650 (Thread node props from a deriver), #1664 (new nodes, a call
and ledger item kinds), #1704 (optional `BackendInfo` fields and a parity
mark).
