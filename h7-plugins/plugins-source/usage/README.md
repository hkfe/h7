# usage

Shows what your agents use, across every session on this machine: the
current session's tokens and cost in the status line, and daily totals in
`/usage`. It can also warn you once a day when the day's cost passes a
budget.

```
h7 plugin install usage
```

## What it does

- **Status line**: the session's input and output tokens, and its cost when
  the backend reports one: `↑12k ↓3.4k $0.25`. These are the server's own
  running totals for the session, so they stay right after a plugin reload.
  The segment has low priority, so on a narrow window other segments keep
  their place first.
- **Daily totals**: every `usage` event the backends send is added to that
  day's totals (UTC), for the whole machine and per model. They live in H7's
  global memory under `usage/day/YYYY-MM-DD`, and days older than
  `keep_days` are dropped.
- **`/usage`**: a table for this session, today, yesterday, the last 7 days
  and the last 30 days, plus today per model. In `h7 attach` the same table
  comes as a notice:

  ```
  This session                12k in      3.4k out     $0.25
  Today                       13k in      3.4k out     $0.75  4 turns
  ```
- **Budget**: with `daily_budget` set, a warning toast appears the first time
  in a day that the day's cost passes it.
- **Tool `usage_report`**: lets an agent read the same figures as JSON:
  `{ date, session, today, yesterday, week, month, "model:<name>" }`. Each
  entry is `{ input_tokens, output_tokens, cost_usd, turns }`.

Costs are what the backends report. Claude Code reports a cost per turn.
Codex reports tokens only, so its cost shows as `–`. Input tokens include
cached ones.

## Commands

| Command | What it does |
|---|---|
| `/usage` | Tokens and cost: this session, today, yesterday, 7 and 30 days, today per model. |

## Settings

| Key | Default | Meaning |
|---|---|---|
| `status` | `true` | Show the session's tokens and cost in the status line. |
| `daily_budget` | `0` | Warn once a day when the day's cost passes this many US dollars; `0` never warns. |
| `keep_days` | `90` | Days of daily totals to keep (1 to 3650). |

```
h7 config set plugins.usage.daily_budget 20
```

## Permissions

| Permission | Why |
|---|---|
| `memory = ["global"]` | The daily totals, shared by all sessions and projects. |

No files, programs, sessions or network.

## Follow-ups

These wait for H7 APIs that have not landed yet:

- **Context window use** (`ctx 64%`) and a toast suggesting `/handoff` when a
  session nears its limit. Both need the context size and the model's window
  in the status ctx (GAP-6).
- **Totals per backend.** Hooks do not yet see the session's backend. Today
  the breakdown is per model, which names the backend in practice.
- **Days in local time.** The sandbox has no time zone, so days are UTC.
