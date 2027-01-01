# Changelog

## 0.8.1

- The model call says which chat it is for: with several accounts of one agent, a chat's text goes only to the account the chat is on.

## 0.8.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- Lists the `thread` scope `edit`, which renaming a chat needs. H7 0.6 grants `thread` no scope a plugin does not list.

## 0.7.0

- Lists the scopes its calls need: `storage` `write`, `backends` `complete`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.6.0

- Runs on H7 0.6: it hears the threads' log entries, reads them with `threads.transcript`, asks the helper model with `backends.complete`, and renames the thread at its own address.
- Loads at start (eager) instead of on a thread's first message.
- A rename to a title autotitle did not give is yours: H7 0.6 logs every rename the same way, so autotitle tells them apart by the title it gave.
- The once-per-run notice for failed titles and the store-full warning are gone: failures go to its log.

## 0.5.5

- An answer that talks to you ("I can't open those files") is no longer taken for a title.

## 0.5.4

- A title check that H7 stops for running too long, as it can on a busy computer, is made again a second later. Before, no
  chat got a title again until H7 restarted.

## 0.5.3

- One title call at a time for all chats together. On load it caught up every open chat at once, and H7 refused the calls
  past its limit ("too many model calls at once"), each with a notice.
- A title call may use 2048 tokens, not 24: models that think spent the 24 and the call failed ("exceeded the 24 output
  token maximum"). The answer is still cut to one line of six words.
- A failed title is logged and asked once more a minute later. If that fails too, the chat waits for your next message,
  and only the first such failure of a run shows a notice.

## 0.5.2

- A thread that changes its agent keeps its title: one that comes while it changes is not lost, and a name of yours is not replaced.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: the titles store is typed (`Storage:GetRecord<<Title.State>>`), and the specs too. No change in behaviour.

## 0.5.0

- Plugin API v2: schema 3 manifest, `src/` layout and specs.
- New: `every_minutes` re-titles on a timer, only after a new prompt.
- `every_prompts` replaces `every`, and counts your prompts, not turns. The old key still works.
- Titles survive a restart (a thread record store), so a reopened chat is not titled again until it is due.
- A long chat keeps its first exchange in the title prompt: it is kept in the store, as the newest entries no longer hold it.
- A failed title is asked again only after your next message, not every minute.
- No model call when there is nothing to title from (the chat could not be read, or has no text yet), so a good title is never replaced by one from nothing.
- A full store no longer stops titling: titles are kept until H7 restarts, and a warning says so. The quota is 1MB.
- A new chat's first message counts, also when it comes before the chat has an id, so the first title comes after the first turn.

## 0.4.0

- Names each chat after the first exchange and checks the title every few turns.
