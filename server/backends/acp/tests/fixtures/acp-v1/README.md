# ACP v1 exchanges (synthetic)

The agent messages in `../../driver.rs` and in `src/map.rs`'s tests are
**synthetic**: written from the Agent Client Protocol v1 documentation
(agentclientprotocol.com: initialization, session setup, prompt turn,
tool calls, permission requests, cancellation), not recorded from a real
Gemini CLI or OpenCode run. That is why `h7_acp::EXPERIMENTAL` is true.

Before an ACP preset is offered to users, record a real exchange per
agent (with `H7_ACP_TRACE`-style logging, never in CI) and add it here.

`turn.jsonl` (synthetic, hand-built for H7 0.6): a `session/new` reply,
a thought, an `execute` tool call, its permission request, its result, a
line of another session, a text chunk and the `session/prompt` reply.

`from-05.jsonl` (synthetic, copied for the 0.5 differential test
`tests/diff_05.rs`, and a fixture of the contract suite in `tests/contract.rs`): the agent messages of the 0.5 tests
(`server/h7-acp/src/map.rs` mod tests and `server/h7-acp/tests/driver.rs`)
as one stream: the handshake replies, turns ended by `session/prompt`
replies (`end_turn`, `cancelled`, `max_tokens`, `refusal`), permission
requests, a client file request, lines of other sessions, a `session/load`
reply, a login error and a last turn the output ends in. Not recorded.

`session_new*.json` (synthetic, written from the ACP v1 session setup and
session config options documentation for H7 0.6): one `session/new`
reply each, on one line.
- `session_new.json`: `configOptions` with a mode option, a model option
  whose choices are partly in a group, and a `thought_level` option (plus
  the older `modes`, which the config options replace).
- `session_new_legacy.json`: no `configOptions`, only the older `models`
  (`availableModels`, `currentModelId`) and `modes`.
- `session_new_bare.json`: neither: the agent lists no models or modes.
