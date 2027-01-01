# status

Each thread's context, cost and usage limits in the status line:

```
━───── 21%  $1.84  5h 42%  week 18%
```

- how full the context is after the last turn, or `12k context` when the
  backend did not say of how much;
- what the thread has cost so far;
- the account's usage windows as the thread's backend last reported them,
  in warn from 95%, and `limited · resets 14:05` while the backend
  refuses turns, until that reset passes, or `paid extra usage` while
  turns go on with it. They go when the thread moves to another backend or
  account.

Parts with nothing to say are left out. The segment of a thread shows
only in a window that shows that thread.

It is drawn from the thread's typed events (`Threads.Events`: `turn_ended`,
`limits` and `route_changed`). The first time it hears of a thread, it reads those
entries back from the thread's log, so a reopened chat shows its whole
cost.

It has no settings.
