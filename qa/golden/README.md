# Recorded 0.5 event streams

Five event streams recorded from a 0.5 server, kept as test data for the
desktop app's transcript (`clients/desktop/test/transcript.test.ts`,
"the golden scenes play whole"). That test plays each one into a
`Transcript` and checks that every tool call gets its result and that no
item key comes twice.

| File | What it holds |
|---|---|
| `v1/transcript/text.jsonl` | a plain turn |
| `v1/transcript/tool-kinds.jsonl` | one call of each tool kind, the batch unfolded |
| `v1/agents/subagents.jsonl` | todos and a batch of two subagents, one asking an approval |
| `v1/approvals/allowed.jsonl` | an approval answered allow |
| `v1/approvals/denied.jsonl` | an approval answered deny |

Each line is one message a 0.5 client got (`{"type": "event", ...}` and
others); the test reads only the `event` lines.

Nothing records these again: the 0.5 capture tool (`h7-qa`) and its
scenarios were removed with the 0.5 server. They are frozen. The TUI's
scenes (`clients/tui/snap`) play over the SDK's `FakeGateway` and do not
read them. Remove a file here only together with the test that reads it.
