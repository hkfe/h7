# usage

Shows how full each session's context is and what the work costs, so you hand
off or switch models before quality drops.

```
h7 plugin install usage
```

## What it does

- **A meter in the status line**, for the session you're looking at:
  `ctx 64% · 182.4k tok · $0.42 · $3.10 today`. That's context used (when the
  backend reports it), the session's tokens, the session's cost and today's
  spend across every project. Cost appears only for backends that report it
  (Claude). Codex sessions show context and tokens. The context part turns
  yellow at `warn_at` and red at `alert_at`.
- **A nudge before the context fills up.** At 80% a toast suggests `/handoff`.
  At 95% it warns again. Once the context shrinks (after a compaction or a
  handoff), the toasts can come back.
- **Daily totals** of tokens, turns and cost, for this project and for all
  projects, kept for 60 days in H7's memory on this machine.
- **`/usage`** opens a bottom panel with today, the last 7 days and the last
  30 days, for this project and for all projects, plus the current session.
- **A daily budget** (optional): a warning once a day when the day's spend
  passes `daily_budget`.

The meter is also the plugin's `h7.status` segment, cut to 32 characters, for
status lines that show the `status` value. If yours does, set `statusline` to
`false` so the meter doesn't appear twice.

## Commands

| Command | What it does |
|---|---|
| `/usage` | Open the usage panel, or close it if it's open. Also prints today's totals. |
| `/usage today` | Print today's totals for this project and for all projects. |
| `/usage now` | Print this session's meter (useful in `h7 attach`, which has no status line). |

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `statusline` | `true` | Show the meter in the status line. |
| `warn_at` | `80` | Context percentage for the `/handoff` suggestion. |
| `alert_at` | `95` | Context percentage for the warning. |
| `daily_budget` | `0` | Dollars per day; past it, a warning once a day (0 turns it off). |

## Permissions

- `memory = ["global", "project"]`: daily totals for all projects (global)
  and for this one (project).

Nothing else: no files, no programs, no network.

## Waiting for

- **Context accounting for Claude (GAP-6).** H7's `usage` event has no
  context size yet. Codex reports it (`thread/tokenUsage/updated`, read from
  the raw event), so Codex sessions show `ctx N%` today. Claude sessions show
  tokens and cost until `usage` gains `context_tokens` and `context_window`.
  The plugin already reads those fields when they're present.
- **`/handoff`** comes from the `handoff` plugin. Without it, the toast's
  suggestion has nothing to run.
