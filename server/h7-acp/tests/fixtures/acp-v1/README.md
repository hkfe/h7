# ACP v1 exchanges (synthetic)

The agent messages in `../../driver.rs` and in `src/map.rs`'s tests are
**synthetic**: written from the Agent Client Protocol v1 documentation
(agentclientprotocol.com: initialization, session setup, prompt turn,
tool calls, permission requests, cancellation), not recorded from a real
Gemini CLI or OpenCode run. That is why `h7_acp::EXPERIMENTAL` is true.

Before an ACP preset is offered to users, record a real exchange per
agent (with `H7_ACP_TRACE`-style logging, never in CI) and add it here.
