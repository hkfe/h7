# H7 0.6.0 Plan 14: client parity

**Goal:** Every H7 client (the TUI now, the desktop app later) shows the same choices and the same state, and CI catches a client that falls behind.

**Spec:** `docs/superpowers/specs/2026-12-25-h7-core-0.6-design.md` section 9.5 (Client parity). Where this plan and the spec disagree, the spec wins.

**Rule:** The server owns every list. Clients only draw what the server sends. All user-visible wording (labels, help, reasons) comes from the server.

## What gets built

- One `Option` shape for every user choice (effort, mode, model, permission mode, settings, plugin settings), defined once in the schema TOML and generated for Rust, TS and Luau.
- A catalog in the state tree: `catalog/providers/<id>/models/<model>`, `catalog/commands[]`, `catalog/settings[]`, and `threads/<id>/selection`, filled from the live provider and rewritten whole on any change.
- One TS package, `@h7/client` (`sdk/ts`), with the generated types and all non-drawing logic. The package is `@h7/sdk` today; the sdk track renames it.
- A hello reply with the protocol version and feature capabilities; a version mismatch is refused with an upgrade message.
- Shared action ids for keybindings, generated from the schema and exported by `@h7/client`.
- A parity guard in GitHub CI: a generated ledger, a `parity.toml` per client, a lint for hard-coded choice lists, and a "Surfaces" section in the PR template.

## Tracks

| Track | Scope | Owner files | Depends on |
|---|---|---|---|
| schema | `Option` type (TOML to Rust, TS, Luau); catalog node types (`catalog/providers/<id>/models/<model>`, `catalog/commands[]`, `catalog/settings[]`, `threads/<id>/selection`); action-id registry; hello reply fields (protocol version, feature capabilities); ledger emission (every state node, request and action id) | `server/services/schema`, generator changes in `server/services/gen` | none: goes first and blocks all others |
| backends | Fill the catalog from the real provider: Codex app-server `model/list` (`supportedReasoningEfforts`, default); Claude Agent SDK `supportedModels()` / `supportedCommands()`; ACP `configOptions` and `available_commands`; API backends from their model metadata. No guessed lists | `server/backends/*` | schema |
| catalog | Server writes `catalog/settings[]`, `catalog/commands[]` and the provider lists, rewriting the whole list on any change (no partial merges); plugin options and commands in the same lists, tagged by `source`; `threads/<id>/selection`; handshake refusal on a protocol version mismatch | server state tree and gateway code that writes these nodes and answers hello | schema |
| sdk | `@h7/client` in `sdk/ts`: generated types, connect and reconnect, the state tree replica, selectors `effortOptions(thread)`, `models()`, `commands(filter)`, `settings()`, `answerPrompt()`, the action registry export, ignoring unknown fields, and a warning hook for an unknown Option kind or node | `sdk/ts` | schema |
| guard | Check each client's `parity.toml` against the generated ledger (an unmarked item fails CI); lint for literal effort, model, mode or command name arrays in client code; "Surfaces" section in `.github/pull_request_template.md`, one line per client. Kept apart from the 0.5 behaviour ledger `qa/parity/ledger.toml` and the template's existing "Tests" parity line | guard script and its CI job, `.github/pull_request_template.md` | the lint and the template can start at once; the ledger check needs schema |
| tui | `clients/tui` draws only from `@h7/client`; remove its hard-coded lists; map keys to shared action ids; add `clients/tui/parity.toml` | `clients/tui` | sdk and guard |

## Order

schema, then backends, catalog and sdk in parallel, then guard, then tui.

```
schema -> { backends, catalog, sdk } -> guard -> tui
```

The guard track's lint and PR template change have no schema dependency and can land early. Each track builds on the types the schema track puts on `core-0.6` and never defines its own copy of them.

## Desktop

`clients/desktop` is an unmerged external PR stack. Do not push to, close or merge those PRs. The desktop gets a `parity.toml` only once it is on `core-0.6`. Until then, what the desktop must change (draw from `@h7/client`, drop its own lists, map keys to action ids, add its `parity.toml`) is written up separately for the owner to pass on.

## Skip

No server-described UI, no per-client protocols, no client-side effort guessing from model names, no copied command lists, no AI parity reviewer.

## Testing

Follow the approved testing rules.
- Contract tests with fakes, in the crate or package that owns the boundary (`fake_<thing>()` behind a `testing` feature). For example: the schema track tests that the `Option` type and ledger are emitted, the catalog track tests whole-list rewrite and the version refusal, and the sdk track tests its selectors against a fake replica.
- Assert outcomes, one behaviour per test. Do not test generated code, TUI layout or copy, or config files (lint them instead).
- The gate is GitHub `ci` on Linux and Windows. No devbox and no local cargo builds.
