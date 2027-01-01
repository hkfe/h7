# Trial: Claude Code session files from the H7 log

Routes spec 7.8 (owner decision 2), task R13 of contract plan (b). A trial
behind a flag. Nothing depends on it, and no follow-up task is planned
until the owner decides.

## What it does

When a thread moves to Claude and the next message must bring the whole
history (a full seed), H7 can write that history as a new Claude Code chat
file and start Claude with `--resume <new id>`, instead of putting the
history as text in front of the person's message.

- The file goes in `<CLAUDE_CONFIG_DIR of the account, else ~/.claude>/projects/<the thread's folder, encoded as the CLI does>/<new id>.jsonl`.
  For now the server writes only for the default login: a route with an
  account gets the text seed until the account's config dir is passed to
  the writer (after accounts, R10).
  An existing folder for the thread's folder is reused. A folder name
  longer than the CLI keeps whole (200 characters) needs a hash H7 does
  not copy, so it falls back to the text seed unless the folder exists.
- Claude's own tool calls become real `tool_use` and `tool_result` lines.
  Tool calls from other backends become assistant text, as the text seed
  renders them (`[run] cargo test`, then `ok:` and the output). Thinking,
  images, file diffs and summaries are left out. A call with no result gets
  an error result, so the history is one the API takes.
- `seed_sent.kind` is `session_file`. The person's message goes alone.
- H7 only creates new files. It never opens a file that exists.

Any error falls back to the text seed:

- the file cannot be written: the message carries the text seed;
- the CLI says at start that it lacks the chat: the driver starts a new
  chat, H7 removes the file it wrote, and the message carries the text
  seed;
- the session does not start: H7 removes the file it wrote;
- the CLI says so only later: the seed stays due (`Carries::File` turns to
  nothing on the `session_not_found` notice), and the next message brings
  it as text.

The trial writes a file only when the whole history fits the target's
budget uncut (seed plan `Fits`). A history that needs item caps or a
summary gets the text seed.

## Turning it on

`claude_session_file` is config-only (routes spec 12, T16): no picker or
settings screen lists it. At the top of `~/.h7/config.toml`:

```toml
claude_session_file = true
```

The server reads it at start. Off by default.

## What CI checks

`server/backends/claude/tests/it/seedfile.rs`, against chat files recorded
from Claude Code 2.1.337 and 2.1.358 and scrubbed
(`server/backends/claude/tests/fixtures/seedfile`):

- every line the writer makes uses only keys both versions write, for its
  kind (user text, assistant text, `tool_use`, `tool_result`), and has the
  keys the CLI reads (`parentUuid`, `uuid`, `sessionId`, `message`, ...);
- ids are UUIDs and distinct, each line's `parentUuid` is the line before
  it, the blocks of one reply share a message id, and a result links to its
  call (`sourceToolAssistantUUID`), as in the recorded files;
- the folder follows the account's `CLAUDE_CONFIG_DIR`;
- an existing file is never modified, and a failed write leaves no file.

`server/threads/tests/it/send_seed.rs` and `route_state.rs`: the file is
resumed in place of the text seed; a write error, a file the CLI does not
open and the flag off each send the text seed; a session file the CLI
says it lacks is owed again.

CI cannot run a logged-in `--resume` turn, so it does not check that the
CLI opens the file.

## Manual run (devbox)

Not yet run: these numbers are still owed before the trial is decided.
The numbers below come from a manual run on the devbox with a
logged-in Claude Code, and are filled in by hand, stated as such.

Steps, for each pinned CLI version:

1. Set `claude_session_file = true` in the devbox's H7 config and restart
   the server.
2. Start a thread on Codex in a scratch repository. Run five turns that use
   tools (read a file, run the tests, edit a file, run them again, explain
   the change).
3. `/model` to a Claude model, then ask: "What did we change, and did the
   tests pass after the change?"
4. Note whether the CLI opened the chat (`thread.session_started` names the
   file's id, no `session_not_found` notice), the answer, and
   `turn_ended.context_tokens`.
5. Repeat step 2 and 3 with the flag off, for the text seed's numbers.

| CLI version | Resumes the file | Answer right (file / text) | First turn tokens (file / text) | Notes |
|---|---|---|---|---|
| 2.1.337 | not run yet | | | |
| 2.1.358 | not run yet | | | |

## Open questions for the owner

- The lines say `version` 2.1.358 whatever CLI runs. If a CLI refuses a
  file from another version, H7 could read the installed version first.
- A file the CLI used is kept after the chat ends, as the CLI's own chats
  are. It shows in `claude --resume`'s list. A file it did not use is
  removed.
- The wait for the CLI to say it opened the chat (up to 3 seconds, as for
  a delta) comes before the message goes.
