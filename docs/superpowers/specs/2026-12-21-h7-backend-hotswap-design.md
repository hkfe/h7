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
| Permission mode | `default`, `acceptEdits` and `plan` carry. Any other (`auto`, `dontAsk`, bypass) becomes `default`, never the mode in `config.toml`, which could allow more. If the target does not take the mode, the swap fails. While the old agent has not confirmed the last mode the user chose (`Snapshot::asked_mode`), the stricter of the two carries. |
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
`earlier` (one entry for each backend at most), `pending`, and `points`
(see "Swap points").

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
before anything can resume it. `Session::close` marks the thread closed, stops
its own driver, and then takes the launch lock once. So it returns only when
an old driver that a swap (or a relaunch) took out of the state has stopped
too. `Hub::end` holds `opening` until then, and nothing else can resume the
chat meanwhile. (Built already.)

**Launch.** `start` resumes: with a fork, as today; while pending, the chat
of `earlier(current backend)`, or none; otherwise `status.session_id`. It
clears `pending.started` and `carried`.

A **new** chat whose first turn never succeeded is not resumed by a later
process, by design. Codex may not have written it, and it would hold a
handoff the user cannot see. The next process starts another new chat, with
the whole conversation up to then.

**Send.** Everything sent to a driver goes through one function (`send_with`
and the queue both use it). A handoff must have everything the thread said
before it, so no message overtakes the renewal of the texts (see "Renewing
the handoff"):

- `send_with`, when a swap is pending and no turn runs, first waits on
  `fence(5 s)`: after waking the thread, before the relaunch for a new effort,
  and with the `state` lock released. Then it takes the lock again and checks
  `Closed` and everything else as today. If the fence times out, the message
  is refused and nothing changed; the window gives it back.
- A queued message is not sent by the end of a turn that leaves the swap
  pending. `renew_handoff` sends it, after it set the new texts, if no turn
  runs. (Codex may have thrown the message before it away: an interrupt
  before the handshake is done does that, and reports a success.) The end of
  a turn that settles, or with no swap pending, sends it as today.
  `Transition::sleep` refuses while a message is queued.

While pending:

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
  goes out as it is. If `pending.from` is none, this chat is the first the
  thread has: also set `status.session_id = started` and `pending.from` to
  the current backend with this chat, model and effort. It stays pending, and
  the chat is not resumed. But the thread is now kept, sleeps and closes as
  any thread with a chat, and a restart does not lose what the agent did.
- `TurnEnded` with `is_error: false`, `carried`, and `started` known:
  **settle**. `status.session_id = started`, drop the backend's entry from
  `earlier`, `pending = none`, drop the texts. This is done in `fold`,
  before the broadcast.
- Any other `TurnEnded`: `carried = false`, still pending. The next message,
  queued or not, carries the handoff again.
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
| The user interrupts the turn | Codex reports success: the chat has the handoff, so it settles. Before `Started` it does not, and the next handoff has the interrupted message. Claude reports an error: the handoff goes again. |
| A slash command ran first, then sleep, a new effort or a restart | Still pending. The next message starts a new process, and its handoff has the command and what came of it. |
| The thread is closed while the swap stops the old agent | `close` waits for that. The record is the pending one. |
| A second swap before any message | See step 3. The agent in between leaves no trace. |
| It sleeps | It stays pending. The next message starts it as above. |
| Restart in any of these states | Pending on the same target with a new handoff from the transcript, and no `started`. |
| The save after the swap fails, or the server is killed before it | The old record: the thread is back on the old agent, with its chat. |
| The save after settling is lost | Still pending in the record: the handoff goes once more. The name and the pin are kept (see "Names"). |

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
      its log (step 4), asleep before or not. Its Claude file is gone or
      cannot be found: `wake` takes that for "not written yet", and a window
      that opened the thread, or a first try of this swap, woke it already.
      A thread gets its chat only after its first message, so a log with
      nothing in it means that the conversation is missing. That holds for an
      owned transcript that was lost too. After a new message there is
      something to hand over, and the swap works.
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

**Renewing the handoff.** In `forward`, after **every** `TurnEnded` and every
`Ended`, whether it failed or not: right after `publish`, before `refresh` and
before the plugins hear of it, if the session's snapshot has a pending swap,
build the texts again from the log and call `session.renew_handoff`. A turn
that settled has nothing pending any more, so nothing is built for it. A turn
that succeeded may still leave the swap pending (a slash command), and a sleep
or a relaunch after it sends no `Ended`: this is the only moment to do it.

`fence` orders this with a send and with a swap: a forwarder that has reached
the fence has renewed the texts for everything before it. Therefore nothing
that `forward` calls may wait for a transition of the session.

**What windows get.** `forward` turns `Update::Swapped` into a `status`
event (new model, mode, effort, not busy) and an info `notice`, in order
with the rest, both in the log. `refresh` then sends `session_updated`.
There is no protocol change. `chat_id` in the record changes only when the
swap settles. A window may already show the id from the `started` event, so
it is an alias of the thread from then on (see "Names"). `chat_thread` also
matches `pending.started` in the session's own snapshot, as it does the
session's own id: the hub may not have taken in the event yet.
Plugins hear the ordinary `status` and `notice`; nobody hears `ended`,
`closed` or `background_ended`.

**Testing without a plugin API.** Tests reach the engine only through the
socket. With the `testkit` feature only, the integrator adds a command to
`requests::run_command`: name `testkit-swap`, `args` the backend. It answers
`handled: true`, or the `Failure`. A normal build must not have it. Two fault
points (`H7_CHAOS`) stop a swap that settles: `hub.settled`, before the record
is saved, and `hub.move_chat`, after that, before the name moves. Tests
that use it are named `testkit_...`, as the CI job for that feature expects.

## Lock order

From the outside in; a lock is only taken with locks above it held.

```text
Hub.opening
  Hub.memory                    Session.launch (transition; never with Hub.memory)
    Hub.state                     Hub.state, or Session.state (never both)
      Session.current (leaf)        Session.current (leaf)
```

- `Session.current` is held only to copy the `Arc` or set it. Never call
  `Backend` methods with it held.
- Never take the session's `state` with the hub's `state` held, nor the
  other way round. With the hub lock held only `backend_id`, `caps` and
  `owns_transcript` may be called.
- `swap_backend` holds no hub lock when it calls `fence`, `swap`, `wake` or
  `swappable`, nor does anyone who sends a message: the forwarder needs
  `Hub.state`, and `Hub.memory` for a save, to reach the fence. The
  forwarder never takes a transition or `opening`.
- `Session::close` takes the transition for a moment. `opening` may be held
  then, but never `Hub.state`, `Hub.memory` or a transition of the session,
  and the forwarder never calls it.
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

## Swap points

`SwapMemory::points` has every swap that settled, in order: the agent left,
the agent joined, the position and the time. No client sees it yet.

- **Position**: the conversation events in the transcript when the user
  changed the agent, counted as `EarlierAgent::seen`. Not when the swap
  settled: messages sent in between, also those the new agent failed to
  answer, were for it, and are in its part. The time is of that moment too.
- **Written when the swap settles.** Until then `PendingSwap::start` holds
  the agent left, the position and the time. A second swap before that keeps
  the agent left (the one that last worked) and takes its own position and
  time. If the thread settles on the agent it left, there is no point.
- **A thread whose first agent never gave a chat** names that agent as left.
  One in which nothing was said has no memory, and no point.
- **A chat that is gone** (`chat_gone`) is pending on its own agent, with no
  `start`: no point.
- **The transcript is lost**: the points stay, all at position 0, as `seen`
  does. They came before anything said from then on, so the last of them
  tells whose part begins there. The same holds whenever two points have the
  same position.
- **Kept** as `swap.points`, and `swap.pending.start`. Missing, or in a shape
  this version does not know, they read as empty; the thread is held all the
  same. A pending swap without `start` settles without a point.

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
- A conversation that fits in `MAX_CHARS` goes whole. The limits of 10,000
  and 20,000 hold only for one that does not.
- The last answered turn before an unanswered message is part of the latest
  exchange: if it does not fit it is shortened to its message and its end,
  not dropped.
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
- **A refused turn.** At a usage limit Claude Code writes its reason as if it
  were the answer. The log then has `user`, `text` (the reason), `notice`
  ("the turn failed: " and the same reason) and `turn_ended` with `is_error`.
  Such a text is left out, so the message counts as unanswered. The last
  text of a failed turn is one if the notice gives it as the reason, whatever
  its words (other API errors too). The wording of the limit message alone
  counts only if it is the whole text, and the turn failed or the log does
  not say how it ended: a log read from Claude's file has no `turn_ended`.
  A turn that succeeded never loses its text. Codex writes no text there,
  only a notice. The counts (`seen`) include these texts as before.
- The same message sent again right after a turn that failed with no answer
  is there once, the last time, with a line that has the number of earlier
  attempts. Other repeated messages are all there.
- Unanswered messages do not take the room of the last answered turn: up to
  half of what the latest turn leaves is kept for it. They share the rest,
  and are cut if they do not fit, to 400 characters at the least. Only if
  even that is too much does the gap begin there.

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
          "pending": {"backend": "codex",
                      "start": {"from": "claude", "at": 12, "time_ms": 1}}}}
```

- **Pending**: `backend`, `chat_id`, `model` and `effort` are `pending.from`
  of the snapshot. `swap.pending` has the backend, model and effort the
  thread is on now. `mode` is the current one in both cases. A swap whose
  `from` is none is not kept, as a thread without a chat is not kept today:
  that lasts only until the new agent gives its first chat.
- **Settled**: the fields are the thread's own, and `swap.pending` is absent.
- **Aliases**: `kept_of` writes `live.aliases` and the chat id of every
  `earlier` entry, each once and never the record's own `chat_id`. A save can
  come before the hub took in that a swap settled; the record then has the
  old chat among its aliases all the same. So whoever looks for a chat in a record (`closed_thread`,
  `same`, `reopen`, `chats.list`) needs only `chat_id` and `aliases`.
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
   match, when either record has `swap`, if one's `aliases` have the other's
   `chat_id`: a thread reopened and swapped between two saves has another
   chat id by then.
3. In `start`, two records for one chat, one with `swap` and one plain Claude
   record without it. Two threads must not resume one chat. In this order:
   - **The same `id`**: a crash came between writing `backend-threads.json`
     and `threads.json`, just after the swap. The plain one is the old state
     of the same thread: drop it, whatever chats the two name.
   - **The chat is only an alias of the swapped record** (an `earlier` one):
     an older server opened it as a thread, and may have gone on in it. Keep
     the plain record, and take the chat out of `aliases` and `earlier` of
     the swapped one. It is a thread of its own again, listed, with all of
     its work. A swap back to Claude starts a new chat with the whole
     conversation. A swapped record in the closed list is treated the same.
   - **The chat is the held swapped record's own `chat_id`**: drop the plain
     one, and set `notice` on the swapped one: messages sent from the older
     version are not shown here (Claude knows them). But if the swapped one
     has a `recovery_error`, keep both: it cannot be held, and the plain one
     works. If the swapped one is in the closed list, keep both too:
     `closed_chats` leaves it out while the other is held.
   Each of these is logged.
4. In `read`, a record with `swap` whose snapshot is **not found**: no
   `recovery_error`. Clear `transcript_file`, call `transcript_lost()` and set
   `notice` (what was said before is not shown, and cannot be handed over).
   Its chat still works. A snapshot that is there but damaged, or cannot be
   read, stays a `recovery_error`, and so does any on a record without `swap`.
5. `chat_gone`, `transcript_lost`, `resumes`, `runs_on` and `memory` are
   written; test them, also with several swaps.

`Kept::notice` is never written to a file. `reopen_one` publishes it as a
warning, as it does for `interrupted`.

### What other versions do with these records

| Version | Swapped record on Claude | Swapped record on Codex |
|---|---|---|
| 0.4.0 and older | Reads only `threads.json`: the thread is not listed. Claude's chats still are. The record and snapshot are not touched, and are back after an upgrade. | The same. |
| From #742 to before this | Reads it as a Claude thread and resumes `chat_id`: it works. It shows only Claude's own part. Its next save moves the thread to `threads.json` without `swap` and removes the snapshot, so H7's copy of the other agent's part is lost. | Works, with its transcript. Its next save loses `swap`, so it is an ordinary Codex thread from then on. |
| A thread such a version (from #742 on) could not open | Its record is kept with `swap`, through `extra`, but moves to `threads.json`, and its snapshot is removed. This version holds it again without what was said before (point 4). | Kept as it was, with `swap` and the snapshot. |

While pending, all of these get the agent that worked last. No release loses
anything; only builds of `staging` between #742 and this do. What a thread's
older chat got in an older version is in a thread of its own after the
upgrade (point 3).

## Names, pins, aliases and titles

The thread's name, pin and plugin meta do not move while a swap is pending.
Only the aliases grow: when `forward` hands on a `started` event of a thread
that changed agent, its chat becomes an alias, unless it is the thread's chat
(`note_chat`). The id is taken from the event, as the snapshot may have lost
it already if the process died at once. `kept_of` adds `pending.started` too,
for a save that comes before that. If that chat is
given up, it still finds the thread and is not listed beside it, also after a
restart. When the swap settles, `read_status` sees `A -> B`, and A becomes an
alias. What changes there:

- The aliases must never hold the current id, nor an id twice: remove old
  and new, then push the old one. A swap back is `B -> A`, where A is an
  alias already. `move_extras` took A's entry when it moved to B, so nothing
  old wins over what moves back.
- **The record goes first, then the extras.** `chats.json` and the thread's
  record are two files, and a kill between the two writes must not lose the
  name. So for a thread with `snapshot.swap`: set the alias and the new id
  under the hub lock, release it, call `self.save()`, and call
  `move_chat(A, B)` only if `memory.written` has this thread with chat B. If
  it has not (the disk is full), leave the extras on A, keep the name and
  pin that `live.naming` has, and go on: the next start moves them. A thread
  that never changed agent does what it does today.
- **On reopen** (both paths, see `mend` below) extras that are still on an
  alias move to the record's `chat_id`.
- `naming()` reads Claude's title from Claude's file. For an owned
  transcript keep the title the thread had
  (`live.naming.claude_title`, else `live.first_user`), and read only the
  name and the pin.

The older chat of the thread on Claude has its own row in Claude's list.
`chats.list` leaves out every Claude chat that is an alias of a held or
closed thread that changed agent (its `earlier` chats are among them). For
the chat such a thread is on, the thread's title wins. A closed entry
replaces the Claude row with the same id.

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
- **`mend`**: one helper of the hub, called for a record with `swap` by
  `reopen` *and* by `reopen_closed`, before the naming is read and before
  `reopen_one`. It takes the ids Claude has (`core.chat_ids()`; none if they
  cannot be listed: then no chat counts as gone).
  1. The chat is gone: if `runs_on()` is Claude and `thread.resumes()` is a
     chat that is not listed, call `thread.chat_gone()`. H7 has the
     conversation, so the thread goes on in a new chat. Today's rule, that a
     Claude thread whose file is gone is not held, is for records without
     `swap` only. A record the user closed weeks ago needs this most: Claude
     removes old chats.
  2. Extras left behind: for each of `aliases` that `chat_extras()` has an
     entry for, `move_chat(alias, chat_id)`. The naming is read after it.
- **Sleep**: `Transition::sleep` keeps `history` and `stamps` of an owned
  transcript. `wake_held` reads no file for one: it is awake, and `Woke` goes
  out. The hub keeps the log.
- **Close**: the record, pending or not, goes to the closed list and comes
  back from it as from a restart. If its snapshot is gone, call
  `transcript_lost()`. If it is there and cannot be read now, the thread is
  not opened and stays closed: held without it, the next save would remove it.
- **The folder is gone** at a start: a thread whose transcript only H7 has goes
  to the closed list; any other is not kept, as before.
- **A save** pairs each owned transcript with a snapshot that is not newer
  than it (`Hub::caught_up`, by a fence): a record must not say that a turn
  ended while the turn's last text is not in the log yet. `end` does the same.
  `follow_chat` saves on the forwarder, which cannot wait for itself, so
  `read_status` does not take in that a swap settled before the log has the
  end of that turn (`settles_early`).

### Every place that must ask "does H7 own the transcript"

For the integrator, in `hub.rs` unless another file is named. These test
`caps().history` or `backend == DEFAULT` today, or rely on it.

| Place | Now | Must be |
|---|---|---|
| `kept_of` | `caps.history`, `live.session.backend_id()` | `transcript` and `transcript_file` if owned, that is `snapshot.swap.is_some()` or no `caps.history`; `backend` from the snapshot; the pending rules above; `swap` |
| `reopen` | `backend == DEFAULT` and not in `stored` | `mend` for `swap`; caps of `runs_on()`; title |
| `reopen_one` | `restore_thread`; `!caps().history` for the log | `restore_swapped`; `owns_transcript()`; publish `thread.notice` |
| `reopen_closed` | the snapshot is lost | `transcript_lost()`; `mend` for `swap` |
| `closed_chats` | Codex only | Claude records too; leave out held ones by chat and alias |
| `end` | `backend_id() != DEFAULT` takes `memory` | `owns_transcript()` |
| `sleep_one` | `caps().history` lets the log go | `!owns_transcript()` |
| `fork` | `caps().fork` | also refuse when `snapshot.swap` is some |
| `chat_thread` | id and aliases | also `pending.started`, from the session's snapshot |
| `read_status` | `move_chat` at once | the alias for `pending.started`; save, then move |
| `read_status`, `naming`, `chat_changed` | Claude's title | the thread's title |
| `forward` | | renew the handoff, after every end of a turn or process |
| `switch_backend` (the new thread) | | unchanged |
| `requests.rs`, `chats` | adds the closed ones | leaves out and replaces rows as above |
| `kept.rs`, `write_with_closed` | `backend == DEFAULT` | `&& swap.is_none()` (PERSISTENCE) |
| `session.rs`, `wake_held`, `sleep`, `start` | reads the store, clears history, resumes `session_id` | as above (SESSION) |
| `plugins.rs`, model calls | `backend_id() != DEFAULT` | also refused while a swap is pending, from one `Snapshot`: the user's next message is what sends the conversation to Claude, not a plugin |
| `session.rs`, `start`; `lib.rs`, `swap_target` | `DEFAULT` for folder settings and config | unchanged: about the agent |

`set_effort` lists efforts before it takes the `state` lock: SESSION must
check under the lock that the agent is still the same, and refuse if not.

## Who fills what

| Builder | Files | Work |
|---|---|---|
| HANDOFF | `h7-server/src/handoff.rs` | `build`, `notice`, their tests |
| SESSION | `h7-core/src/session.rs`, `lib.rs`, `backend_tests.rs`; also `swap.rs` and `Agents::restored` in `agents.rs` if they need a fix | `swappable`, `swap`, `renew_handoff`, `restore_swapped`, launch, send, fold, sleep and wake; tests of those and of `swap_target`, `fence` and `Agents::restored` |
| PERSISTENCE | `h7-server/src/kept.rs` | the five points above, tests with old files and with failed saves |
| FAKES | `devtools/fake-claude/` | see below |
| INTEGRATOR | `hub.rs`, `requests.rs`; and the small changes in `events.rs` (protocol `Agent` and `Todo` back to core's), `main.rs` (the `allow`) and `h7-history` (`WRAPPERS`) | the hub's part, the table above |

### Tests that must be there

Each was a hole in the first version of this design. `S` is for SESSION with
`FakeBackend`, `P` for PERSISTENCE, `H` for tests through `testkit-swap`.

- H: swap; a slash command that succeeds; a new effort; a message. Its
  handoff has the command's turn. The same with a sleep in place of the new
  effort, and with a restart.
- S: with a pending swap, a send waits until the listener renewed the texts,
  and is refused if it never does. A queued message goes with the renewed
  texts, after an error and after a "success" that did not settle.
- H: a Claude thread whose file is gone is refused with `Unreadable`: twice in
  a row while asleep, and with a window on it.
- S (there already): `close` waits for a process that is being replaced.
- H: swap a thread whose first process died before it gave a chat; the first
  turn on the new agent fails. The thread survives a restart, and the idle
  timeout, with its transcript.
- H: swap to and fro, close, delete the Claude file, reopen, send: a new chat
  with the whole conversation. The same with a restart in place of the close.
- H: name and pin a thread and swap it; the server dies between the settling
  and the save, and between the save and the move of the extras. Both are
  there after the restart, and the older chat id still finds the thread.
- H: the first turn on a new agent fails, then a restart: the chat that was
  given up is not listed, and finds the thread.
- P: each case of points 3 and 4, with old files.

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
