# status

> Not a default on H7 0.6: the TUI draws the status line itself. This plugin is for H7 0.5.

The status line's right side:

```
opus 5.5 high · ────── 21% · $1.84 · 2/14 tasks  ctrl+t · ◎ goal · 5h 82% · ▤ 2 queued   │   ⠹ 9 running · 2 waiting  ctrl+b
```

![The status line](assets/status.png)

- the model (as its backend labels it) and the effort;
- how full the context is, or `12k context` for a reopened chat whose
  window is not known yet;
- the chat's cost;
- the todo list's progress;
- the thread's `/goal` while it is on, then `✓ goal met` for a few
  seconds;
- the 5-hour usage window from 80%, in warn from 95%, and
  `limited · resets 14:05` once the limit is reached;
- the messages queued for after the turn;
- the subagents running or waiting now, the waiting count pulsing; after
  the batch, `✓ 15 done` for a few seconds, fading out at the end.

Parts with nothing to say are left out.

## Settings

`[plugins.status]` in `config.toml`:

- `done_seconds` (default 4): how long `✓ 15 done` stays after a batch of
  subagents finishes.
