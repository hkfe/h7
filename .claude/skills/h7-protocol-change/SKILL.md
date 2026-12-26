---
name: h7-protocol-change
description: Change H7's client-server protocol (protocol/rust, h7-protocol) without breaking older or newer clients. Use for any new message, field, error code or capability, or any change to the hello.
---

# h7-protocol-change

## Rules

- A temp `H7_HOME` and `H7_LOCK_DIR`, never `~/.h7`.
- `fake-claude` only. Never run the real `claude`.
- Stop only processes you started, by pid.
- One cargo build at a time, with `-j 2`, and no `bun` while it runs.
- No console windows and no browsers.
- Commits and pull requests end with the h7-agent co-author line and no
  other attribution (AGENTS.md).

## Decide the kind of change

- **A capability** (`protocol/rust/src/caps.rs`): something the server
  sends only to clients that list it in their declaration. Add the name
  to `ALL` and gate it in `Conn::wants` (server/h7-server/src/conn.rs).
- **A shape**: a new message, field or error code. Fields are optional
  (`#[serde(default)]`, `skip_serializing_if`), so an older peer that does
  not know them reads the rest.
- Bump `PROTOCOL` only for a shape a client of the previous protocol
  would misread. Keep `MIN_PROTOCOL` unless the owner decides to drop the
  oldest clients.

## Checklist

1. The Rust types in `protocol/rust/src` (`message.rs`, `client.rs`,
   `ui.rs`, ...), with a doc comment saying which protocol added them.
2. `protocol/CHANGES.md`: one line per change under its protocol.
3. The TypeScript: add new types to the list in `protocol/rust/src/ts.rs`,
   then `H7_WRITE_PROTOCOL_TS=1 cargo test -p h7-protocol protocol_ts`
   rewrites `clients/tui/src/protocol.ts` and `clients/desktop/src/protocol.ts`. Commit it: a test fails when
   it is stale.
4. `protocol/rust/tests/round_trip.rs`: the new shape both ways, and an
   old message without it still parses.
5. A conformance scenario in `protocol/conformance/` (format:
   `devtools/h7-qa/README.md`).
6. `clients/tui/mock/server.ts` answers as the server now does.
7. `protocol/conformance/hello-v6.toml` still passes: a protocol-6
   window is served as before and gets nothing protocol 7 added.

Then run, one build at a time:

```
cargo test -p h7-protocol -j 2
cargo build --locked -p h7-server -p fake-claude -p h7-qa -j 2
target/debug/h7-qa run protocol/conformance qa/scenarios/smoke
```
