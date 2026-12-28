# Subagent probe: what the Claude CLI stream shows about subagents and workflows

Sources: the `h7-claude` parser (`server/h7-claude/src/parse.rs`, `Event` in
`server/h7-backend/src/event.rs`), H7's subagent tracking
(`server/h7-core/src/agents.rs`), the fixtures in
`server/h7-claude/tests/fixtures` (the subagent ones are hand-built in the
recorded format, not recorded: see their README), `devtools/fake-claude`
(`scenarios/subagents` is a byte copy of `subagents.jsonl`), and the public
Agent SDK TypeScript reference and stream-json docs (read on the web; the
CLI was never run).

**Confidence:** docs plus hand-built fixtures. No field below has been
confirmed from a recording of a real Task or Workflow run.

## Exposed by the stream

| What | Where | Read by H7 today |
|---|---|---|
| Subagent start | the parent's `tool_use` block for `Task` or `Agent` (id, `description`, `subagent_type`, `prompt`, `run_in_background`) | yes (`ToolCall`, then fakeback's `subagent_start`) |
| Parent link of every subagent line | `parent_tool_use_id` on assistant, user and stream_event lines: the Agent, Task or Skill call that started it; `forked-command-<id>` for a forked skill | yes (`Event::Nested { parent }`) |
| Nesting | an inner Task call arrives on a line whose `parent_tool_use_id` is the outer one; `parent_agent_id` names the parent agent (CLI 2.1.202+, on SessionMessage) | the first yes; `parent_agent_id` no |
| Stable agent id | `agent_id` on subagent messages, equal to `task_id` on its task events (SDK 0.3.292+). The docs say to key on it: a resumed subagent keeps its first `parent_tool_use_id` | no |
| Subagent tool calls and results | its own `tool_use` and `tool_result` blocks with `parent_tool_use_id` | yes (nested `ToolCall`, `ToolResult`) |
| Subagent finished text and thinking | its assistant lines | yes (nested `Text`, `Thinking`), not logged by fakeback |
| Subagent tokens | `usage.output_tokens` per subagent message (and `message_delta` usage when partial messages stream for it) | yes (nested `Usage`) |
| Foreground end and result | the Task or Agent call's `tool_result` in the parent (`AgentOutput`: completed with agentId, totalDurationMs, totalTokens), `is_error` for failure | yes (`ToolResult`; fakeback ends the agent) |
| Background launch | the call's `tool_result` comes at once with the launch notice (`AgentOutput` async_launched with agentId and outputFile) | yes (fakeback keeps the agent open) |
| Task lifecycle | `system` `task_started` (task_id, tool_use_id, description, run_id); `task_progress` (with `summary` when `agentProgressSummaries` is on); `task_notification` (status completed, failed or stopped; summary; output_file) | only `task_notification` (`TaskEnded`) |
| Waiting on approval | `can_use_tool` carries `tool_use_id`, which names the subagent's call, so the waiting phase is attributable | yes (`ApprovalNeeded.tool_use_id`) |
| Workflow launch and end | Workflow tool output (`WorkflowOutput`: taskId, runId, workflowName, transcriptDir, status async_launched); its end arrives as a task notification | as a plain tool result and `TaskEnded` |
| Turn totals | `result.usage` (main agent only), `modelUsage` per model with subagents included, `total_cost_usd`, `duration_ms` | `TurnEnded` |

## Not exposed, or not seen by H7 today

- **A workflow's inside.** Only its launch, progress summaries and end are in
  the stream. Its phases, its agents and their streams are not: per-agent
  transcripts are files under `transcriptDir`.
- **Live subagent text.** The docs say stream_events are main-session only
  (their `parent_tool_use_id` is always null). `subagents.jsonl` puts nested
  `message_start` and `message_delta` lines there; the parser handles both
  (usage falls back to the assistant line when no `message_start` was seen).
- **Subagent tokens beyond per-message usage.** `result.usage` leaves
  subagents out; `modelUsage` adds them in only per model and only at the
  turn's end.
- **Background agents between notifications.** Without
  `agentProgressSummaries`, a background agent shows only its launch and its
  end (and its own lines, if the CLI forwards them, as the hand-built
  fixture assumes).
- **Ignored by the parser today:** `task_started`, `task_progress`,
  `agent_id`, `parent_agent_id`.

## What fakeback maps (spike)

`send` (a synthetic one opens each turn: fixtures rarely echo the user
line), `tokens`, `tool_call` (then flush), `tool_result` (output cut to
4 KiB), `turn_end` (then flush), `subagent_start`, `subagent_end`. Each
payload is JSON with `agent` (null for the main agent, else the subagent's
id). `tokens` carries the count as both `tokens` and `n` (the gateway reads
`n`). Subagents start on a `Task` or `Agent` call, or implicitly when lines
name an unknown parent (`kind` `forked_skill` for `forked-command-*`, else
`unknown`). A foreground subagent ends on its call's result, a background
one on its `task_notification`, a forked or implicit one at the turn's end.
Text, thinking, approvals and the rest are not logged in the spike.

## Consequence for mirrored workflows (spec 7.2)

- `Task` and `Agent` subagents can be mirrored as child threads with live
  status, tool calls, tokens and the waiting phase.
- Background agents and workflows can get a child with start, progress
  summary and end. Otherwise they show as one opaque child carrying the
  parent's status, as the spec allows. A workflow's inner agents cannot be
  mirrored live from the stream.
- Plan 1 parser work: read `task_started` and `task_progress`, key agents on
  `agent_id`, nest with `parent_agent_id`, and turn on subagent text
  forwarding if the CLI offers a flag.
- Spike choice to revisit in Plan 1: fakeback writes subagent events into
  the parent's log, tagged with `agent`. The spec wants each subagent's
  events in `thread.child("agent", id)` with start and end mirrored in the
  parent.
- Owner decision: allow one `devtools/drift` recording of a real Task run
  and a real Workflow run to confirm this table.
