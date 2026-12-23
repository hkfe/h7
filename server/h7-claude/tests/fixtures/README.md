# Claude CLI fixtures

Recorded stdout of the real `claude` CLI in stream-json mode, sanitized:
absolute paths are `REDACTED_PATH`, thinking signatures `REDACTED`, account
data and hook lines removed, and the `init` line's inventories (tools, MCP
servers, slash commands, skills, plugins) cut to generic entries. No user
names, home paths, emails, tokens or account ids.

`fake-claude` (devtools/fake-claude) replays these files in tests.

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

Hand-built in the recorded line format (no recording), for H7's own tests:

| File | What it shows |
|---|---|
| `approval_always.jsonl` | two `can_use_tool` requests for `cargo test a` and `cargo test b` |
| `approval_parallel.jsonl` | one message with two `Bash` calls, `cargo test a` and `cargo test b`, whose `can_use_tool` requests both come before any answer |
| `subagents.jsonl` | a `TodoWrite`, then a `Task` subagent: its own `TodoWrite`, a `Bash` call behind a `can_use_tool` request, its text, and the Task's result (subagent lines carry `parent_tool_use_id`). Like a recorded `--include-partial-messages` stream, each subagent message has a `message_start` and its assistant line carries only that early usage snapshot (`output_tokens` 1); the final count is in its `message_delta` |
| `subagents_background.jsonl` | a `Task` with `run_in_background`: its call answered at once with the launch notice, the turn ending, then the agent's `Bash` call behind a `can_use_tool` request and the `task_notification` that ends it |
| `initialize_models.jsonl` | the answer to `initialize`, only its `models` (made-up ones, field names from the Agent SDK's `ModelInfo`): a `default` entry, and models that list their efforts, only say they take one, and take none. A real answer also holds account details: never paste one here |
