# Tasks

Runs timers and background tasks

Timers and tasks. Every callback runs as a task under the plugin's
budgets; Await yields only the task. A task ends 60 s after it started,
waiting in Await included (h7/deadline_exceeded): longer waits belong in
Every or Delay. A wait (ms) is clamped to at most a day; a negative one
is 0. A plugin holds at most 32 spawned tasks, 64 timers (Delay, Every
and a pending Debounce), 256 pending sleeps and 256 tasks waiting at
once; one more is h7/too_many.

| | |
|---|---|
| Version | 2.0.0 |
| Set | plugin |
| Stability | stable |
| Sensitivity | basic: listed together |

## Tasks

### `Tasks:Delay`

```luau
function Delay(self, ms: number, fn: () -> ()): Timer
```

Once, after ms. Errors: h7/too_many (64 timers already).

Since 2.0.

### `Tasks:Every`

```luau
function Every(self, ms: number, fn: () -> ()): Timer
```

Every ms; a shorter ms is raised to 250. Errors: h7/too_many (64 timers already).

Since 2.0.

### `Tasks.Spawn`

```luau
Spawn: (<T>(self: Tasks, fn: () -> T) -> Future<T>) & ((self: Tasks, fn: () -> ()) -> Future<nil>)
```

Run fn as its own task after the current entry returns. The Future has fn's result, or nil when fn returns nothing. When fn raises, the Future fails with the error's code and message (h7/task_failed when it has no code), or h7/deadline_exceeded past the wall cap. A failure the plugin awaits or takes with Then is logged, not counted against the plugin; one nothing observes is a plugin error. Errors: h7/too_many (32 tasks already).

Since 2.0.

### `Tasks:Sleep`

```luau
function Sleep(self, ms: number): Future<nil>
```

Resolves after ms. A task that awaits it still ends 60 s after it started. Errors: h7/too_many (256 sleeps pending).

Since 2.0.

### `Tasks:Debounce`

```luau
function Debounce(self, ms: number, fn: () -> ()): () -> ()
```

A function that calls fn once, ms after the last of a burst of calls. Its pending call is a timer: calling it raises h7/too_many when the plugin holds 64 timers already.

Since 2.0.

### `Tasks:Now`

```luau
function Now(self): number
```

Server time, Unix milliseconds (the fake clock in tests).

Since 2.0.
