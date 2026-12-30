# @h7/client

The TypeScript client of H7 0.6.0 (spec section 9): ProtoWire v1 over the
WebSocket bridge or the local pipe, the generated service clients, and a
read-only replica of the state tree.

- `src/gen/`: generated, never edited. `bash scripts/gen.sh` rewrites it
  from `server/kernel/proto`, `server/wire/proto` and
  `server/services/schema`; it needs cargo and Node, so run it on a machine
  with cargo (never the devbox). `H7_BLESS=1 cargo test -p h7-services-gen
  --test sdk_ts_fresh` rewrites only the top-level `.ts` half (no Node
  needed). That is enough only when no proto output changes: for a new or
  changed service or message, run `gen.sh` so `src/gen/pb/` follows, and
  commit both.
- `bash scripts/check.sh`: install, generation fresh, `tsc`, `bun test`,
  with the Node on PATH. GitHub `ci` runs the same script (the `sdk` job,
  Linux and Windows); on Linux it installs the pinned Rust toolchain and
  the freshness step reruns all of `gen.sh`. Without cargo, or with
  `--no-cargo`, the freshness step regenerates only the pb files of the
  committed protos. It compares `src/gen` with the working tree, so run it
  on a clean, committed tree.
- `bun test` alone runs the unit tests anywhere Bun 1.4.5 is installed.

## Tests

Layer 1 is the PR gate: the `sdk` job of `.github/workflows/ci.yml` runs
`tsc` and every `bun test` on Linux and Windows, and on Linux reruns
`gen.sh` (cargo builds h7-services-gen) and diffs all of `src/gen`.
Everything in it is fast and deterministic.

- **Logic with fakes.** Delivery (outbox, inbox, dedupe), replica and view
  logic are unit tests over fakes.
- **Time is injected.** Every SDK timer goes through a `Clock`
  (`src/clock.ts`): `Dialer`, `Link` and `Rpc` take `clock`, and
  `dialHandshake` takes it last. Tests pass `fakeClock()`
  (`src/testing/clock.ts`), which moves only in `advance` (or `skew`, a late
  timer). Tests never call `setTimeout`, `Bun.sleep` or `Date.now`, never
  poll, and never assert wall-clock durations: they wait on signals
  (`status`, `connected`, `waiting`, `clock.armed`) and assert the times
  timers are set for. `realClock` wraps the platform's timers and has no
  tests of its own.
- **Transports run the conn contract.** `test/support/conn_contract.ts`
  exports `connContract(name, makePair)`: envelopes arrive in order both
  ways, `recv` is undefined once the peer closed, `send` rejects after
  close. `memPair`, the SDK's fake transport, runs it in
  `test/conn.test.ts`, and the WebSocket bridge and local pipe transports
  run it in `test/transports.test.ts`. ws and pipe may use loopback, and
  only they, because the transport is the contract.
- **Fake names.** New fakes are named `fake<Thing>()` (`fakeClock`). Two
  older ones are not yet: `memPair` and `TestPeer` (`src/testing/peer.ts`),
  and `TestPeer` has no contract suite shared with the real node. Open
  item for Plan 12 Task 9 (the FakeGateway).
- **The fake gateway passes the gateway contract.** The FakeGateway (Plan
  12 Task 9) must pass the same gateway contract cases that Task 10's
  `sdk_ts.rs` / `gateway.e2e.ts` run against the real gateway.
- **Client conformance is release layer.** Task 10 (the SDK against a real
  gateway) runs in release checks, not in the PR gate.
- **Clients run the shared scenarios.** `conformance/runner.ts` replays each
  `conformance/scenarios/<id>.json` on the FakeGateway to the SDK models and
  to a client's real port and `IntentSurface` (contract spec 10).
  `test/conformance.test.ts` runs them on a window built from the SDK alone
  and checks that the runner catches drift; each client runs them in its
  own `conformance.test.ts`. A client parity mark `supported: <id>` names
  the scenarios that back it (`clients/PARITY.md`).
- **Golden ProtoWire vectors** are contract fixtures shared with the Rust
  crates: both sides read the same files, and `H7_BLESS=1` rewrites them.
