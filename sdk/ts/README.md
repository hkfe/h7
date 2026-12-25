# @h7/sdk

The TypeScript client of H7 0.6.0 (spec section 9): ProtoWire v1 over the
WebSocket bridge or the local pipe, the generated service clients, and a
read-only replica of the state tree.

- `src/gen/`: generated, never edited. `bash scripts/gen.sh` on the devbox
  rewrites it from `server/kernel/proto`, `server/wire/proto` and
  `server/services/schema`. `H7_BLESS=1 cargo test -p h7-services-gen --test
  sdk_ts_fresh` rewrites only the top-level `.ts` half (no Node needed).
- `bash scripts/check.sh` (devbox): generation fresh, `tsc`, `bun test`.
- `bun test` alone runs the unit tests anywhere Bun 1.4.5 is installed.
