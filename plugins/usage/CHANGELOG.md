# Changelog

## 0.10.0

- The panel leads with what you used today, in the last 7 days and in the period, then one line on what the cost means: an estimate at API list prices, which a subscription does not bill.
- Models show their share of the tokens; days read "today", "yesterday", "Mon 28 Dec", with the latest 14 listed.
- Costs no longer repeat "est." in every cell, and "Read again" is "Refresh".

## 0.9.1

- A read that fails also shows what to do about it, from the error's next step.

## 0.9.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).
- No longer lists `history` `usage`: it is the service's basic scope, held by declaring `history`.

## 0.8.0

- `/usage` opens the Usage panel in the window that ran it.

## 0.7.1

- A spec on the 0.6 test harness checks that H7 grants both reads `/usage` makes. No change in behaviour.

## 0.7.0

- Runs on H7 0.6: the figures are a panel (`alt+l` in the TUI) instead of a screen with tabs, with buttons for 7, 30 and 90 days.
- Stored chats by day and by model, as before. New: what the agents reported for H7's own threads, per model.
- Not on 0.6 yet: costs per thread, plugins' model calls, and the plan's limit windows (each client shows limits itself).
- Asks for the History `usage` scope only (`history:usage`, no chat text).

## 0.6.0

- `/usage` opens at once and fills in as your chats are read; opened again, it starts with what it showed last. Before, it opened only after the read.
- Limits: asks each agent how much of its plan is used, with no message needed first. Before, it showed only what a thread had reported since H7 started, which for Claude was often nothing.
- Limits: with more than one agent on, each has its name, and one agent's limits are never shown as another's.

## 0.5.3

- The first turn after H7 starts counts, and so does a new chat's first turn that ends before the chat has an id.
- `/usage` right after closing it opens it again. Before, it could open nothing.

## 0.5.2

- A default: H7 ships it and seeds it on first start, so it no longer needs installing.

## 0.5.1

- A 0.4 home keeps its thread costs: the first start takes in v1's store
  (each thread's totals and last turns) once.

## 0.5.0

- Plugin API v2: schema 3 manifest, `src/` layout and specs.
- `/usage` is a full screen with tabs: Day, Model, Thread, and new Plugins and Limits tabs.
- Plugins: model calls per plugin, with tokens and costs.
- Limits: the 5-hour and weekly windows with their resets.
- Thread costs live in a thread store, so they follow a renamed or resumed chat.
- A full store makes room for a new thread's name, else drops its totals, so none are kept that the Thread tab and the cleanup never reach.

## 0.2.0

- `/usage [days]`: tokens and costs by day, model and thread, with per-turn costs.
