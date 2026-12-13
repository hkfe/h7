# Long work: tasks, reloads and jobs

A reload replaces a plugin's Luau state, and closures cannot move across.
H7 gives long-running plugin work two protections: the **reload guard**, so
work is never dropped silently, and **durable jobs**, which resume after a
reload or a server restart.

## Named tasks and the reload guard

`h7.task.spawn(fn, { name = "review #52: waiting for CI" })` gives a task a
name (default `task <id>`). `h7 plugin list` shows a plugin's running tasks
by name; tool calls and commands in flight count as running too.

A plugin with running tasks is not reloaded behind your back:

- **A changed file** waits for the tasks to finish, at most 10 minutes.
  Meanwhile `h7 plugin list` shows `reload pending (N tasks)`. Saving again
  while it waits keeps it waiting.
- **`h7 plugin reload <name>`** refuses, lists the tasks and exits 1, unless
  you pass `--force`.
- **`--force`**, disabling the plugin, a failed health check and a server
  stop go ahead and cancel the tasks (each task's `finally` runs). Every
  cancelled task is named in a warning in each session it sent to.

A plugin and every plugin that depends on it reload together, so their tasks
all count. Durable jobs do not hold up a reload: they resume.

## Durable jobs

A job is a long workflow (a review loop, a fanout, an issue-to-PR pipeline)
that outlives a reload and a server restart. It runs as a task with the
plugin's grants and checkpoints its state; the next instance of the plugin
resumes it from the last checkpoint. Test for it with `h7.has("jobs")`.

```lua
-- Defined at load, every load.
h7.job.define("ship", function(job, args)
    local s = job.state or { step = "file_issue", marker = "h7-job-" .. job.id }
    if s.step == "file_issue" then
        job:checkpoint(s)                        -- the intent is durable before acting
        -- Idempotent: find the issue an earlier attempt filed (its body carries the marker).
        s.issue = find_issue_by_marker(s.marker) or file_issue(args.text, s.marker)
        s.step = "fix"
        job:checkpoint(s)                        -- the result is durable before the next step
    end
    job:progress("waiting for CI on #" .. s.issue)
    return { issue = s.issue }                   -- the job's result
end)

h7.command("ship", function(text, ctx)
    local id = h7.job.start("ship", { text = text }, { key = "ship:" .. ctx.session })
    ctx.notice("started job " .. id)
end)
```

| Function | Description |
|---|---|
| `h7.job.define(name, fn)` | While loading: `fn(job, args)` runs each job of that name. `job` has `id`, `name`, `key`, `state` (the last checkpoint, `nil` at first), `resumed`, `job:checkpoint(state)` and `job:progress(text)`. What `fn` returns is the job's result. |
| `h7.job.start(name, args, { key? })` | Starts a job and returns its id. At most one unfinished job per `key`. |
| `h7.job.list()` | `{ { id, name, key, status, progress, started_at, resumes } }`. `status` is `running`, `done`, `failed` or `cancelled`; `started_at` is Unix time in milliseconds. |
| `h7.job.get(id)` | One job, with its `result` or `error`; `nil` if unknown. |
| `h7.job.cancel(id)` | Ends it cancelled. |
| `h7.job.wait(id, { timeout? })` | Its result, or raises `failed`, `cancelled` or `timeout`. `timeout` is in milliseconds. |

**Jobs run at least once, not exactly once.** A crash between a side effect
and the checkpoint after it replays that step when the job resumes. So
checkpoint the intent before each external side effect, with a marker you can
find later, and on resume look for the result of an earlier attempt before
acting again, as the example does.

- After a reload or a server start, `h7.job.define(name, fn)` resumes every
  unfinished job of that name with `job.resumed = true` and `job.state` set
  to its last checkpoint. A job whose name is not defined during the load
  fails with `job <name> is no longer defined`.
- A job resumed 3 times without a new checkpoint fails (a crash-loop guard).
- `job:checkpoint` and `job:progress` raise `cancelled` once a cancel was
  asked. Let that error through; do not `pcall` it away.
- Each run of a job has a task's budget (4 hours at most) and obeys the task
  limits.
- A plugin that is disabled or fails leaves its jobs unfinished, with a
  warning in the sessions they sent to; they resume when it loads again.
- Storage: `<home>/plugin-data/<plugin>/jobs.json`, written by the server on
  start, checkpoint, progress and end. Args, checkpoints and results are
  JSON, each at most 64 KiB. A plugin keeps at most 200 jobs: a start drops
  the oldest finished one, and is refused with `limit` when all 200 are
  unfinished.

From the command line:

```sh
h7 plugin jobs              # every plugin's jobs
h7 plugin jobs review       # one plugin's
h7 plugin jobs cancel <id>  # ask a job to end cancelled
```

In the window, `/jobs` lists the same jobs with their state, plugin and age;
Enter shows one, and `c` cancels it after `y/n`. A cancelled job's plugin
sees the cancel within a second, or at its next checkpoint or progress.

**Jobs and AgentTunnel.** An ask that was open when the server stopped is
expired after the restart, so a resumed job asks again from its checkpoint.
See [AgentTunnel for plugins](tunnel.md).
