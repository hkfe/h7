# Claude CLI fixtures

Recorded stdout of the real `claude` CLI in stream-json mode, sanitized:
absolute paths are `REDACTED_PATH`, thinking signatures `REDACTED`, account
data and hook lines removed, and the `init` line's inventories (tools, MCP
servers, slash commands, skills, plugins) cut to generic entries. No user
names, home paths, emails, tokens or account ids.

`fake-claude` (devtools/fake-claude) replays these files in tests.

Every `*.jsonl` here, and every `devtools/fake-claude/scenarios/*/fake-claude.jsonl`,
is a fixture of the backend contract suite (`tests/contract.rs`): add a new
stream file to its list there too.

Last drift check: 2.1.356 on 2026-12-23, no breaking changes (53 new
fields, such as `rate_limit_info.usageScopes` and
`tool_result_meta[].write_kind`). Since 2.1.353, reads in the session's
folder no longer ask `can_use_tool`.

| File | Recorded with | What it shows |
|---|---|---|
| `text.jsonl`, `tool.jsonl` | 2.1.337, iteration 01 | a plain reply; a `Read` call and its result |
| `approval_allow.jsonl`, `approval_deny.jsonl` | 2.1.346, iteration 01 | a `can_use_tool` request answered allow / deny |
| `ask_user_question.jsonl` | iteration 01, shortened | an `AskUserQuestion` request |
| `control_responses.jsonl` | 2.1.346, iteration 01 | answers to `set_permission_mode` and `set_model` |
| `partial_thinking_tool.jsonl` | 2.1.346, iteration 01 | `--include-partial-messages`: thinking, tool input and text deltas |
| `resume.jsonl` | 2.1.346, iteration 01 | a turn after `--resume` |
| `slash_command.jsonl` | 2.1.346, iteration 02 spike | `/h7probe alpha`: a project command expanded by the CLI |
| `compact.jsonl` | 2.1.346, iteration 02 spike | `/compact`, then a turn that still knows the earlier answer |
| `goal_met.jsonl` | 2.1.353, shortened | `/goal you have replied with the word hi`: the CLI's `Goal set: ...` message (`local_command_run`), then a reply that meets it: the turn ends with nothing more |
| `goal_unmet.jsonl` | 2.1.353, shortened | a `/goal` the turn does not meet: the goal's Stop hook feedback (user lines marked `goal_not_met`) twice, then the CLI overriding the hook (`stop-hook-block-cap`) to end the turn |
| `steer.jsonl` | 2.1.353, drift `steer_mid_turn` | a user line written while the turn waits on its Bash request, then the request allowed: one turn's end, the reply ends with `pineapple` (proven) |
| `steer_stop.jsonl` | 2.1.353, drift `steer_then_stop` | the same steered line, then the request denied and the turn stopped: the stopped turn ends, the CLI answers the steered line as a turn of its own, then the follow-up's turn ends (three ends: not proven, so `STEER_SINCE` stays `None`) |

The iteration 02 spike ran
`claude -p --input-format stream-json --output-format stream-json --verbose
--include-partial-messages --permission-prompt-tool stdio --model haiku`
in a scratch folder holding only `.claude/commands/h7probe.md`
(`Reply with exactly this text and nothing else: PROBE-OK $ARGUMENTS`),
in the default permission mode, with prompts that use no tools. The
compact summary text was replaced with a one-line stand-in.

The goal recordings were made the same way (2.1.353, `--model haiku`,
no `--include-partial-messages`), with streaming, hook and
`thinking_tokens` lines dropped, `goal_unmet.jsonl` cut after its second
feedback and its last reply, and the `init` line cut to its main fields.

The steer recordings come from `devtools/drift` (`record --scenario
steer_mid_turn` and `steer_then_stop`), scrubbed by the recorder, with the
`init` line's inventories cut to generic entries, thinking signatures
`REDACTED`, and the `rate_limit_event` and `commands_changed` lines dropped.

Hand-built in the recorded line format (no recording), for H7's own tests:

| File | What it shows |
|---|---|
| `approval_always.jsonl` | two `can_use_tool` requests for `cargo test a` and `cargo test b` |
| `approval_parallel.jsonl` | one message with two `Bash` calls, `cargo test a` and `cargo test b`, whose `can_use_tool` requests both come before any answer |
| `subagents.jsonl` | a `TodoWrite`, then a `Task` subagent: its own `TodoWrite`, a `Bash` call behind a `can_use_tool` request, its text, and the Task's result (subagent lines carry `parent_tool_use_id`). Like a recorded `--include-partial-messages` stream, each subagent message has a `message_start` and its assistant line carries only that early usage snapshot (`output_tokens` 1); the final count is in its `message_delta` |
| `subagents_background.jsonl` | a `Task` with `run_in_background`: its call answered at once with the launch notice, the turn ending, then the agent's `Bash` call behind a `can_use_tool` request and the `task_notification` that ends it |
| `subagents_progress.jsonl` | a background `Agent` call: launch notice, `task_started`, a line of its own with `agent_id`, a `task_progress` summary and a failed `task_notification`; then a background shell's `task_notification` (no agent) |
| `subagents_keyed.jsonl` | the subagent keys beside `parent_tool_use_id` (field names from `spike/fakeback/PROBE.md`): a `Task` call, its `task_started`, a line with `agent_id`, a nested agent under an unknown call with `parent_agent_id`, the call's result with an `AgentOutput` (`agentId`, `totalTokens`, `totalDurationMs`), and a later line with only `agent_id` |
| `workflow.jsonl` | a `Workflow` call launched async: `task_started`, the turn's end, a `task_progress` with only a description, and its `task_notification` naming only its task id |
| `limit_rejected.jsonl` | a turn the plan's limit refuses: a `rate_limit_event` with status `rejected`, then its `result` with `is_error: true`. No rejected event has been recorded yet; replace this with a real capture when one exists |
| `initialize_catalog.jsonl` | synthetic answer to `initialize` (field names from the Agent SDK's `ModelInfo` and `SlashCommand`): a `default` model, models that list their effort levels, only say they take an effort, and take none; commands with an `argumentHint`, a blank one and none; a placeholder `account` field the parser must not read |
| `initialize_only_default.jsonl` | synthetic answer to `initialize` whose only model is `default` and whose command list is empty. A real answer also holds account details: never paste one here |

## Session files (`seedfile/`)

Not streams: the chat files Claude Code keeps in
`<config dir>/projects/<project key>/<session id>.jsonl`, for the session
file trial (routes spec 7.8, `tests/it/seedfile.rs`). Not in the contract
suite's list.

| File | Recorded with | What it shows |
|---|---|---|
| `seedfile/2.1.337.jsonl` | 2.1.337 | a message, a tool call, its result, a reply |
| `seedfile/2.1.358.jsonl` | 2.1.358 | a message and a reply, a message, a tool call, its result, a reply |

Taken from real chats, then scrubbed: only user and assistant lines (no
thinking, sidechain or meta lines), every key kept, every string value
replaced by `x` except `type`, `role`, `userType`, `entrypoint`,
`version` and `stop_reason`, numbers set to 0, `cwd` set to `/work/demo`,
the model to `claude-model`, times to one fixed time, and every id
(line, prompt, session, message, request, tool call) mapped to a fixed
one with its links kept. Lines left out are relinked, so each line's
`parentUuid` is the line before it. The writer's lines may only use keys
these files have.
