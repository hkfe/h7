# Protocol changes

The protocol between `h7-server` and its clients (`protocol/rust`). A
server serves its own protocol and the one before it (`MIN_PROTOCOL` to
`PROTOCOL`); new behaviour within a protocol is gated by a capability a
client declares (`protocol/rust/src/caps.rs`).

## 7

- `hello` gains `min_protocol` (the lowest the client speaks; `protocol`
  is its highest) and `declaration`: who the client is (`kind`, `name`,
  `version`, `platform`, `caps`, `instance`, `pid`, `label`). The
  connection speaks the highest protocol both sides do.
- A protocol-7 hello needs a declaration within its limits, or it is
  refused (`bad_request`) and the connection closes.
- A protocol-6 hello is served exactly as before (the legacy profile):
  every UI piece, no new fields.
- `hello_ok` gains, on a protocol-7 connection, `conn` (the connection's
  number), `caps` (those granted: the declared ones the server knows) and
  `limits` (`max_line`, `backlog`, `max_backlog`).
- A protocol-7 client gets `screen` and `popup` pieces only with
  `ui.screen`, `keys` with `ui.keys` and `list` with `ui.list`, live, on
  attach and in `ui.load`.
- A second `hello` on one connection is refused (`bad_request`); the
  connection goes on.
- `protocol_mismatch` says "speaks protocol 6 to 7": a client of any
  version that only wants to stop the server says hello again with the
  first number.
- `backends.list` lists the agent CLIs a thread can run on (`id`,
  `name`, `enabled`, `experimental`, `why`), from `config.toml`'s
  `[backends.<id>]` tables; Claude Code is always first and on. Nothing
  starts a thread on another one yet.
- Capability `errors.v2`: error codes `unauthorized`, `forbidden`,
  `overloaded`, `deadline_exceeded`, `cancelled`, `too_large` and
  `unavailable`, and `retry`, `after_ms` and `details` on errors. A client
  without it gets the older code (`busy` for overloaded, deadline and
  unavailable; `bad_request` for the rest) and none of the fields. A
  client decodes a code it does not know as `unknown` (Rust) or
  `internal` (the TUI). A line over 16 MiB is `too_large` with
  `details.limit`; a refused hello has `details.server` and
  `details.client`, the two ranges.
- Capability `ui.form`: the `form` UI piece, typed fields (`toggle`,
  `number`, `text`, `choice`, `multi`, `text_list`, `path`) a client edits
  itself, and the client message `ui.form.reply` (`ui_id`, `rev`, `op`:
  `save` with the changed `values`, `reset` of one field, or `cancel`). A
  client without it, protocol 6 included, never gets a form.
- Start-up warnings go only to a window (`tui`, `web`, `desktop`,
  `mobile`, or a protocol-6 client), not to `qa`, `debug` or `cli`.

## 6

`SessionInfo.asks`, `Agent.todo`, the `list` UI piece, `ui.key` with
`row`, and `open_agent` with `session_id` and `back`.
