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

`session_new*.json` (synthetic, written from the ACP v1 session setup and
session config options documentation for H7 0.6): one `session/new`
reply each, on one line.
- `session_new.json`: `configOptions` with a mode option, a model option
  whose choices are partly in a group, and a `thought_level` option (plus
  the older `modes`, which the config options replace).
- `session_new_legacy.json`: no `configOptions`, only the older `models`
  (`availableModels`, `currentModelId`) and `modes`.
- `session_new_bare.json`: neither: the agent lists no models or modes.
