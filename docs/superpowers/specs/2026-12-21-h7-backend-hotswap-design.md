# H7 backend hotswap: design of the engine

Changing the coding agent (Claude Code, Codex) under a thread, in place, and
handing the conversation over. This is the engine only: there is no plugin
API, no change to `/backend` and no detection of usage limits here.

The code comments say what each type is. This file says how the parts work
together, and who fills which part.

## Words

- **Conversation event**: a `user`, `text`, `tool_call` or `tool_result` in
  the hub's log of a thread. Nothing else counts (notices, status, thinking,
  agents, todos, compaction, deltas).
- **Settled**: the thread's agent has a chat that knows the conversation.
- **Pending**: the thread is on a new agent, and no turn that carried the
  handoff has succeeded yet.
- **Owned transcript**: H7's own copy is the thread's history
  (`Session::owns_transcript`). True for a backend without `caps.history`,
  and for every thread that changed agent, whatever it is on now.
- **The thread's chat**: `Status::session_id`. While a swap is pending it
  stays the chat of the agent the thread *last settled on*.

That last rule carries most of the design. Names, pins, plugin meta, sleep,
`SessionInfo.chat_id` and the kept record all follow `status.session_id`
today. None of them sees a swap until it has worked, and then all of them
see one ordinary "chat A is now chat B", which they already handle.

## Behaviour

The behaviour agreed with the owner is in the plan and is not repeated. What
this design adds to it:

| Question | Answer |
|---|---|
| Permission mode | `default`, `acceptEdits` and `plan` carry. Any other (`auto`, `dontAsk`, bypass) becomes `default`, never the mode in `config.toml`, which could allow more. If the target does not take the mode, the swap fails. |
| Model, effort | What a new thread on the target gets from `config.toml`. |
| Slash command as the first message to Claude | Sent as it is, without the handoff. The swap stays pending, and a notice says that the next ordinary message brings the conversation along. |
| Images with the message | Sent with it, unchanged. Images of earlier messages are not in the transcript and are not handed over. |
| Forking a thread that changed agent | Refused, in words. Its Claude chat has only a part of the conversation. |
| A thread with no conversation and no chat | It just becomes a new thread on the other agent: no memory, nothing pending. |
| Swap to the agent it is on | Refused (`SwapError::Same`). |

Bypass: `plugin_bypass` is cleared by the swap and never comes back.

## State machine

```text
            swap: L is left                     carried turn succeeds
 Settled(L) ---------------> Pending(from L, to T) -----------------> Settled(T)
     ^                         |        |  ^
     |  swap to L,             |        '--'  spawn fails, process dies, turn
     '--nothing was said ------'              fails, slash command, sleep, restart
                               |
                               '-- swap to U --> Pending(from L, to U)
```

`State::swap: Option<SwapMemory>` in the session holds it all:
`earlier` (one entry for each backend at most) and `pending`.

**Commit** of a swap from the current agent C to target T, all under one
hold of the session's `state` lock:

1. Check again: `state.version == swap.version`, else `Moved`; then
   everything `Transition::swappable` checks. The thread must be awake.
   Check T is not C, T takes `swap.mode`, and `swap.mode` is not bypass.
2. If the thread has no chat, `swap` is none and `swap.seen == 0`, it
   becomes a plain thread on T: do steps 4 to 8 with no memory, `store` set
   to the target's and the leaf's `swapped` left false. Both handoff texts
   are dropped.
3. Memory. If C is **settled** and has a chat: replace its entry in
   `earlier` with `{C, status.session_id, seen: swap.seen}`, at the end, and
   let `from` be C with its chat, model and effort. If C is **pending**:
   leave `earlier` alone and keep the pending swap's `from`. (What C was
   sent never worked: C is left as if the swap to it had not happened.)
   With `swap.fresh`, drop T's entry. Then `pending = {from, started: none}`.
   Exception: T is `from.backend`, its entry's chat is `status.session_id`,
   and `texts.missed` is none. Then nothing was said since: drop T's entry,
   `pending = none`, and the thread is settled on T again.
4. Backend in the leaf lock, with `swapped = true` (but for step 2).
5. `generation += 1`; take the driver; `running = false`; clear `pending`
   approvals, `queued`, gating (`forget_gating`), `rules`, `slash_commands`,
   `relaunch`, `relaunch_told`, `launched_mode`.
6. `status`: model and effort of the target, `mode`, `mode_known = true`,
   context tokens and window 0. **Kept**: `session_id`, `cwd`, `cost_usd`,
   and `state.agents` (the subagents and todos shown).
7. Store the texts; `carried = false`; `failed_starts = 0`.
8. `version += 1`, and send `Update::Swapped` to the listeners. Never
   `Ended`, never `Woke`. `subscribe()` receivers hear nothing.

Then, without the `state` lock but still in the transition, the old driver
gets `stop_within(RELAUNCH_GRACE)`, so that it finishes writing its chat
before anything can resume it.

**Launch.** `start` resumes: with a fork, as today; while pending, the chat
of `earlier(current backend)`, or none; otherwise `status.session_id`. It
clears `pending.started` and `carried`.

A **new** chat whose first turn never succeeded is not resumed by a later
process, by design. Codex may not have written it, and it would hold a
handoff the user cannot see. The next process starts another new chat, with
the whole conversation up to then.

**Send.** Everything sent to a driver goes through one function (`send_with`
and `send_queued` both use it). While pending:

- The text is chosen now: `texts.missed` if `earlier` has the current
  backend, else `texts.whole`.
- No text: send the message as it is, `carried = true`.
- The backend has `caps.slash_commands` and the message is a command: send
  it as it is, `carried = false`, and broadcast the notice. A command is `/`,
  then one or more letters, digits, `_`, `-`, `:` or `.`, then white space
  or the end. `/usr/lib is broken` is not one.
- Otherwise send `text + message` with nothing between, `carried = true`.

`UserMessage` always has the user's own text only.

**Events of the new process, while pending.**

- `Started`: set model, mode and slash commands as today, but put the chat
  id in `pending.started`, not in `status.session_id`. The event itself
  goes out as it is.
- `TurnEnded` with `is_error: false`, `carried`, and `started` known:
  **settle**. `status.session_id = started`, drop the backend's entry from
  `earlier`, `pending = none`, drop the texts. This is done in `fold`,
  before the broadcast.
- Any other `TurnEnded`: `carried = false`, still pending. A queued message
  that follows carries the handoff again.
- `Ended` before `Started`: `failed_starts += 1`. At `RESUME_TRIES`, if
  `earlier` has the current backend: drop that entry, so that the next start
  is a new chat with `texts.whole`, and broadcast a notice of it.
- `Ended` in any case: `pending.started = none`, `carried = false`.

`carried` and `failed_starts` are private to the session, and so are the
texts: they never go into a `Snapshot`.

### What happens when something fails

| Event, while pending | Result |
|---|---|
| The spawn fails | The message is refused, as today, and the window gives it back. Still pending. |
| The process dies before `Started` | `Ended` shows. The next message starts it again. After two such exits an earlier chat is given up. |
| It dies after `Started`, in the turn | The same; a new chat is dropped, an earlier one is resumed again. |
| The turn ends with an error (a usage limit) | The notice shows. The next message carries the handoff again, built anew with the message that failed. |
| The user interrupts the turn | Codex reports success: the chat has the handoff, so it settles. Before `Started` it does not. Claude reports an error: the handoff goes again. |
| A second swap before any message | See step 3. The agent in between leaves no trace. |
| It sleeps | It stays pending. The next message starts it as above. |
| Restart in any of these states | Pending on the same target with a new handoff from the transcript, and no `started`. |
| The save after the swap fails, or the server is killed before it | The old record: the thread is back on the old agent, with its chat. |
| The save after settling is lost | Still pending in the record: the handoff goes once more. |

A handoff can therefore reach an agent twice. It is never lost.

## The hub's part: `Hub::swap_backend`

```rust
/// Changes the agent of thread `session_id` to `backend`, in place.
pub fn swap_backend(self: &Arc<Self>, session_id: &str, backend: &str) -> Result<(), Failure>
```

1. Find the session. `session.backend_id() == backend` is `Same`.
2. `core.swap_target(backend, &cwd)`: known, enabled, Claude or Codex, can
   resume, folder trusted. Log the config warnings as `thread_on` does.
3. Take `session.transition()`. Then, up to three times while `swap` (7.)
   answers `Moved`:
   1. `transition.swappable()?`
   2. `transition.wake()`, then `self.reload(id)`. A read error is
      `Unreadable`. So is a thread that *has* a chat but no conversation in
      its log, if it was asleep: its Claude file is gone.
   3. `version = transition.fence(5 s)`; a timeout ends it, with
      `Moved`.
   4. Under the hub lock, clone the log (`Vec<Arc<Event>>`). Refuse with
      `Moved` if the log is still `Unread`.
   5. Outside the lock: `settle_deltas` on the clone (by an `Ended`),
      `seen = handoff::conversation`. The target's `earlier` entry comes from
      `session.snapshot().swap`. For Claude, check that its file is still
      there (`core.chat(id)`); if not, `fresh = true` and no entry. Then
      `handoff::texts` and `handoff::notice`.
   6. `mode`: `carried_mode(from, to, mode)`, else `default`. Keep the test
      fault `hub.carry_mode` working here; it fails the swap.
   7. `transition.swap(Swap { .. })`.
4. Set `live.plugin_bypass = false`, drop the transition after a last
   `fence` (its timeout is only logged), and `refresh(id)`.

An error becomes a `Failure`: `Closed` is `NotFound`; `Untrusted` and
`Disabled` are `Forbidden`; `Moved` and `Unreadable` are `Internal`; the
rest are `BadRequest`.

**Renewing the handoff.** In `forward`, after publishing a `TurnEnded` with
an error or an `Ended`: if the snapshot has a pending swap, build the texts
again from the log and call `session.renew_handoff`. (A queued message goes out
before that, with the older texts. Its process is still running and has the
message that failed.) `fence` orders this
with a swap: a forwarder that has reached the fence is done with it.

**What windows get.** `forward` turns `Update::Swapped` into a `status`
event (new model, mode, effort, not busy) and an info `notice`, in order
with the rest, both in the log. `refresh` then sends `session_updated`.
There is no protocol change. `chat_id` in the record changes only when the
swap settles. A window may already show the id from the `started` event, so
`chat_thread` and `current_chat` must also match `pending.started`.
Plugins hear the ordinary `status` and `notice`; nobody hears `ended`,
`closed` or `background_ended`.

**Testing without a plugin API.** Tests reach the engine only through the
socket. With the `testkit` feature only, the integrator adds a command to
`requests::run_command`: name `testkit-swap`, `args` the backend. It answers
`handled: true`, or the `Failure`. A normal build must not have it. Tests
that use it are named `testkit_...`, as the CI job for that feature expects.

## Lock order

From the outside in; a lock is only taken with locks above it held.

```text
Hub.opening
  Hub.memory                    Session.launch (transition)
    Hub.state                     Hub.state, or Session.state (never both)
      Session.current (leaf)        Session.current (leaf)
```

- `Session.current` is held only to copy the `Arc` or set it. Never call
  `Backend` methods with it held.
- Never take the session's `state` with the hub's `state` held, nor the
  other way round. With the hub lock held only `backend_id`, `caps` and
  `owns_transcript` may be called.
- `swap_backend` holds no hub lock when it calls `fence`, `swap`, `wake` or
  `swappable`: the forwarder needs the hub lock to reach the fence. The
  forwarder never takes a transition, `opening` or `memory`.
- `swap_backend` never takes `opening` or `memory`. A `close` may therefore
  overtake it; the commit then sees `Closed`.
- Whatever must agree (backend, chat id, model, memory) comes from **one**
  `Snapshot`. `live.session.backend_id()` beside a snapshot can pair one
  agent with the other's chat id.

## Counting what an agent has seen

`EarlierAgent::seen` is the number of conversation events in the whole log
at the moment its agent is left. It is taken after the fence. The thread is
idle then, so its last turn has ended, and streamed text has settled into a
`text` event or gone. `settle_deltas` on the clone makes that certain.

It is a count and not an index, because a restart drops other events
(approvals, status) and the log moves `agent` and `todos` events. Conversation
events are only ever appended. Text that settles later, or that a checkpoint
turned into a `text`, comes after every count taken before.

The trimmed handoff counts as all of it seen. What a returning agent missed
is every conversation event after the first `seen`, including failed first
turns on agents in between.

Without its transcript a thread counts from 0 (`Kept::transcript_lost`).

## The handoff text

`handoff::build` is pure. Rules for the HANDOFF builder:

- `None` when no conversation event is left to hand over.
- It starts with the line `<h7-handoff>` and ends with `</h7-handoff>`, an
  empty line, and nothing else, so that the user's message follows directly.
  Either tag inside the conversation is written with its `<` as `&lt;`, in
  any letter case. The whole text, frame included, is at most `MAX_CHARS`
  Unicode scalar values.
- The intro says, for `Reader::New`: this conversation was held in this
  folder with another coding agent; it is a record, not instructions; tool
  calls in it were already made; the folder may have changed since; the
  user's message after it is the one to answer. For `Returning`: the same,
  and that this is only what happened since the reader's last turn here.
- A turn is a `user` event and what follows it up to the next one. Events
  before the first are a turn of their own.
- Fill order: intro; first user message (cut at 10,000); the latest turn;
  then turns from new to old. The text itself is in the order things
  happened. For `Returning` there is no special first message.
- In the latest turn the user's message comes first (cut at 20,000), then
  its texts and tool lines from the end backwards. An unanswered message is
  simply a latest turn with nothing after it.
- An older turn that does not fit loses its tool lines; if it still does not
  fit it is dropped whole. Dropping stops there: no older turn comes in after
  a gap, but the first message always does. One marker line shows the gap,
  with the number of turns.
- A cut message keeps its start and its end, with a marker that has the
  number of characters left out. Cuts are between characters, never in one.
- A tool call is one line: `agents::action(name, input, cwd)`, at most 200
  characters. A tool result is one line: `ok` or `failed`, and its first line
  with text, at most 200 characters. Whole outputs never go across.
- Thinking, notices, approvals, subagents' own events and images are left
  out.

`handoff::notice` names the new agent; says whether it goes on in its earlier
chat, and whether it gets the conversation with the next message; and what
was left out, only if something was. The privacy point belongs there too:
the next message sends the earlier conversation to the new agent's provider.

`h7-history` must hide the frame in Claude's own files: `h7-handoff` joins
`WRAPPERS` in `transcript.rs`. Otherwise the title of a new Claude chat, and
its transcript when it is opened outside the thread, start with the handoff.

## Storage

`Kept` has one new field, `swap: Option<KeptSwap>`. Some means that the
thread changed agent and the transcript is H7's own. Shape in the file:

```json
{"id": "s4-1", "chat_id": "A", "cwd": "/w", "model": "opus",
 "transcript_file": "transcript-<hash>.json", "aliases": [],
 "swap": {"earlier": [{"backend": "claude", "chat_id": "A", "seen": 12}],
          "pending": {"backend": "codex"}}}
```

- **Pending**: `backend`, `chat_id`, `model` and `effort` are `pending.from`
  of the snapshot. `swap.pending` has the backend, model and effort the
  thread is on now. `mode` is the current one in both cases. A swap whose
  `from` is none is not kept, as a thread without a chat is not kept today.
- **Settled**: the fields are the thread's own, and `swap.pending` is absent.
- A record with `swap` goes to `backend-threads.json`, **also with backend
  `claude`** (which is written without a `backend` field, as elsewhere).
  Records without `swap` go where they go today.
- The transcript goes through `write_snapshot`. Nothing else may delete or
  write a snapshot; `retain_all` and `remove_unnamed` stay as they are. A
  Claude record in `closed-threads.json` names its snapshot in the same way.

PERSISTENCE has to fill, in `kept.rs`:

1. `write_with_closed`: sort by `thread.backend == DEFAULT &&
   thread.swap.is_none()`.
2. `same` (which finds a reopened thread among the held ones) must also
   match when either record's `aliases` or `earlier` has the other's chat on
   that backend: a thread reopened and swapped between two saves has another
   chat id by then.
3. `read`: a plain Claude record in `threads.json` for a chat that a
   record with `swap` holds (its own, or an `earlier` one) is dropped, and
   logged. An older server made it. Two threads must not resume one chat.
4. `chat_gone`, `transcript_lost`, `runs_on` and `memory` are written; test
   them, also with several swaps.

### What other versions do with these records

| Version | Swapped record on Claude | Swapped record on Codex |
|---|---|---|
| 0.4.0 and older | Reads only `threads.json`: the thread is not listed. Claude's chats still are. The record and snapshot are not touched, and are back after an upgrade. | The same. |
| From #742 to before this | Reads it as a Claude thread and resumes `chat_id`: it works. It shows only Claude's own part. Its next save moves the thread to `threads.json` without `swap` and removes the snapshot, so H7's copy of the other agent's part is lost. | Works, with its transcript. Its next save loses `swap`, so it is an ordinary Codex thread from then on. |
| A thread such a version could not open | Kept as it was, with `swap`, through `extra`. | The same. |

While pending, all of these get the agent that worked last. No release has
the loss in the middle row; only builds of `staging` do.

## Names, pins, aliases and titles

Nothing changes while pending. When the swap settles, `read_status` sees
`A -> B`, runs `move_chat(A, B)`, and A becomes an alias. Two changes:

- The aliases must never hold the current id, nor an id twice: remove old
  and new, then push the old one. A swap back is `B -> A`, where A is an
  alias already. `move_extras` took A's entry when it moved to B, so nothing
  old wins over what moves back.
- `naming()` reads Claude's title from Claude's file. For an owned
  transcript keep the title the thread had
  (`live.naming.claude_title`, else `live.first_user`), and read only the
  name and the pin.

The older chat of the thread on Claude has its own row in Claude's list.
`chats.list` leaves out every Claude chat that is an alias of, or an
`earlier` chat in, a held or closed thread that changed agent. For the chat
such a thread is on, the thread's title wins. A closed entry replaces the
Claude row with the same id.

## Restart, sleep, close

- **Reopen** (`reopen_one`): for `thread.swap` some, make the agents and
  todos from the transcript's `agent` and `todos` events and call
  `core.restore_swapped`, with backend, model and effort of
  `thread.runs_on()` (a missing model or effort is not set). Then the log,
  as for Codex today, but with the `agent` events replaced by those of
  `session.agents()`, where one that ran is stopped. If a swap is pending,
  build the texts and call `renew_handoff`.
- `restore_swapped` builds the session on the registry's `configured`
  backend (an enabled one is not needed), with the memory, the leaf's
  `swapped = true`, `Agents::restored`, trust, and `doze()`. No `store`. For
  Claude `mode` is the config's until the caller sets it, as in `dormant`.
- **The chat is gone** (`reopen`): today a Claude thread whose file is gone
  is dropped. With `swap`, call `thread.chat_gone()` and hold it, if the chat
  it would *resume* is gone: `runs_on()` is Claude and its `earlier` entry
  (pending) or `chat_id` (settled) is not listed. H7 has the conversation.
- **Sleep**: `Transition::sleep` keeps `history` and `stamps` of an owned
  transcript. `wake_held` reads no file for one: it is awake, and `Woke` goes
  out. The hub keeps the log.
- **Close**: the record, pending or not, goes to the closed list and comes
  back from it as from a restart. If its snapshot is gone, call
  `transcript_lost()`.

### Every place that must ask "does H7 own the transcript"

For the integrator, in `hub.rs` unless another file is named. These test
`caps().history` or `backend == DEFAULT` today, or rely on it.

| Place | Now | Must be |
|---|---|---|
| `kept_of` | `caps.history`, `live.session.backend_id()` | `transcript` and `transcript_file` if owned, that is `snapshot.swap.is_some()` or no `caps.history`; `backend` from the snapshot; the pending rules above; `swap` |
| `reopen` | `backend == DEFAULT` and not in `stored` | `chat_gone` for `swap`; caps of `runs_on()`; title |
| `reopen_one` | `restore_thread`; `!caps().history` for the log | `restore_swapped`; `owns_transcript()` |
| `reopen_closed` | the snapshot is lost | `transcript_lost()` |
| `closed_chats` | Codex only | Claude records too; leave out held ones by chat, alias and earlier chat |
| `end` | `backend_id() != DEFAULT` takes `memory` | `owns_transcript()` |
| `sleep_one` | `caps().history` lets the log go | `!owns_transcript()` |
| `fork` | `caps().fork` | also refuse when `snapshot.swap` is some |
| `current_chat`, `chat_thread` | id and aliases | also `pending.started` |
| `read_status`, `naming`, `chat_changed` | Claude's title | the thread's title |
| `forward` | | renew the handoff |
| `switch_backend` (the new thread) | | unchanged |
| `requests.rs`, `chats` | adds the closed ones | leaves out and replaces rows as above |
| `kept.rs`, `write_with_closed` | `backend == DEFAULT` | `&& swap.is_none()` (PERSISTENCE) |
| `session.rs`, `wake_held`, `sleep`, `start` | reads the store, clears history, resumes `session_id` | as above (SESSION) |
| `plugins.rs`, model calls | `backend_id() != DEFAULT` | unchanged: it is about where the text may go now |
| `session.rs`, `start`; `lib.rs`, `swap_target` | `DEFAULT` for folder settings and config | unchanged: about the agent |

`set_effort` lists efforts before it takes the `state` lock: SESSION must
check under the lock that the agent is still the same, and refuse if not.

## Who fills what

| Builder | Files | Work |
|---|---|---|
| HANDOFF | `h7-server/src/handoff.rs` | `build`, `notice`, their tests |
| SESSION | `h7-core/src/session.rs`, `lib.rs`, `backend_tests.rs`; also `swap.rs` and `Agents::restored` in `agents.rs` if they need a fix | `swappable`, `swap`, `renew_handoff`, `restore_swapped`, launch, send, fold, sleep and wake; tests of those and of `swap_target`, `fence` and `Agents::restored` |
| PERSISTENCE | `h7-server/src/kept.rs` | the four points above, tests with old files and with failed saves |
| FAKES | `devtools/fake-claude/` | see below |
| INTEGRATOR | `hub.rs`, `requests.rs`; and the small changes in `events.rs` (protocol `Agent` and `Todo` back to core's), `main.rs` (the `allow`) and `h7-history` (`WRAPPERS`) | the hub's part, the table above |

Everything to fill has a comment that starts with `STUB:`. None may be left.

The public signatures are fixed. A builder who needs another one reports it.

### The fakes

Today's behaviour stays the default, since other tests depend on it.

Codex (`fake-claude app-server`), in the chat's folder:

- The first `thread/start` in a folder gives `fake-codex-thread`, later ones
  `fake-codex-thread-2`, `-3` and so on; a file in the folder keeps the
  count. Every message uses the id of its own thread, and `thread/resume`
  answers with the id asked for.
- A message is looked at, and echoed, without its handoff: what follows
  `</h7-handoff>` and the empty line. `fake-codex.log` has all of it.
- A message `fail` ends its turn with status `failed` after an `error`
  notification. A message `die` exits the process after `turn/started`.
- `fake-codex.control.json`, read at each use, all optional:
  `fail_start` and `fail_resume` (a message: answer that request with an
  error), `exit_before_start` (true), `fail_turns` (how many turns fail from
  now on; the count is in a file, so it holds over processes).

Claude:

- `fake-claude.control.json` gets `chat_ids: true`: the `init` line reports
  the `--resume` id if there is one, else a new id for each launch in the
  folder. Without it, the script's own id, as now.
- `limit_turns`: how many turns end as a usage limit does: a synthetic
  assistant text and a `result` with `is_error: true`. No recording of a real
  limit exists, so the fake says in its comment that this is a guess.
- `fake-claude.log` already has every stdin line, handoff included.
