---
name: h7-debug
description: Watch a running h7-server through its debug tap with `h7 debug` (or `h7-server debug`), record a trace to a file, and read one back. Use when a window, plugin or QA scenario misbehaves and you need to see the messages between clients and the server, or when a bug report needs a trace.
---

# h7-debug

## Rules

- Tap only a server you started on a temp `H7_HOME`, unless the owner
  asks you to look at theirs. Never stop, restart or send to the owner's
  server; `h7 debug` only reads, and that is the point.
- `fake-claude` only. Never run the real `claude`.
- Stop only processes you started, by pid.
- One cargo build at a time, with `-j 2`, and no `bun` while it runs.
- No console windows and no browsers.
- A recording holds what was typed and what the model said (records
  marked `sensitive`). Read it before you share it, or record with
  `--redact`. Never commit a raw recording.
- Commits and pull requests end with the h7-agent co-author line and no
  other attribution (AGENTS.md).

## Run

It taps a server that already runs; it never starts one. To watch a
server of your own, give it a temp home whose `claude` is fake-claude,
start it hidden, then tap it. From a clone, after
`cargo build --locked -p h7-server -p fake-claude -j 2` (bash):

```
export H7_HOME=$(mktemp -d)
printf 'claude = "%s"\n' "$PWD/target/debug/fake-claude" > "$H7_HOME/config.toml"
target/debug/h7-server > "$H7_HOME/server.out" 2>&1 &   # note its pid; stop it with `h7 stop` or that pid
target/debug/h7-server debug clients
target/debug/h7-server debug --kind wire --type "session.*" --count 50
```

`h7 dev` gives you such a server too: set `H7_HOME` to `~/.h7-dev`.

`h7 debug ...` does the same through an installed H7, whose server must
have the debug tap (the version that brings `h7 debug`, or newer). An older
`h7-server` does not know `debug` and would start a server instead, so do
not point `H7_SERVER` at one.

- Narrow it: `--session ID`, `--conn N` (from `debug clients`),
  `--client-kind tui,qa`, `--kind in,out,wire,life,log`, `--type GLOB`,
  `--grep TEXT`. Lists may repeat or be comma-separated.
- `--kind claude` shows each `claude` process's own lines instead: what H7
  wrote to its stdin and what it printed (stream-json, every token). They
  show only when `--kind` names them, live or in `view`. The answer to
  `initialize` shows as `(hidden by H7: ...)`: it can hold account details.
- `--kind plugin` shows each plugin entry (event, key, command call,
  timer, approval) with its plugin and time, and plugin errors and
  overruns. Use it when H7 feels slow or a plugin seems not to run. Use it when a turn's events look wrong
  and you need to know whether Claude or H7 is at fault.
- `--kind lock` shows each time a timed server lock (`hub.state`,
  `hub.memory`, `hub.opening`) was taken: where (file and line), how long
  the caller waited and how long it held it. Locks are timed only while
  such a tapper runs. Lock records are server-wide: `--conn`, `--session`
  and `--client-kind` do not narrow them.
- `--count N` stops after N records, so a background run ends by itself.
- `--json` prints records as JSON lines, for tools.
- `--out FILE` also records to FILE (JSON lines, flushed per record).
- `debug view FILE [filters]` reads a recording back.
- `debug stats FILE [filters] [--json]` sums a recording up: per request type the count, how many got a reply, p50/p95/max time and error codes; then requests with no reply, and records the recording lost. Start a slow or stuck request hunt here. A recording made with `--kind plugin` (alone or with others, e.g. `--kind wire,plugin`) also gets a plugin table, busiest first: entries, p50/p95/max/total ms, errors and overruns; start a "H7 feels slow" hunt there. A recording made with `--kind lock` gets a lock table per call site, longest held in total first: count, wait p95/max, hold p95/max/total ms; a site that holds long while others wait is the one to shorten.
- `debug chrome FILE [filters] --out T.json` turns a recording into a
  Chrome trace: a track per connection with each request a slice from
  send to reply, plus Claude and plugin tracks. Point the user at
  ui.perfetto.dev to see where time went; it holds names, ids and error
  codes only.
- `debug state` is the server and every client, as JSON.

## Read a trace

Each line is `time(UTC)  conn kind  thread  mark  message`:

- `->` a line a client sent, `<-` a line the server queued for it;
- `**` a client connected, said hello (its declaration) or left;
- `..` a `server.log` line, `!!` records this tapper missed;
- `>>` a line H7 wrote to `claude` (by pid), `<<` one it printed, `!>` its
  stderr;
- `fn` a plugin ran (`motion event 0.42 ms`), failed or overran.
- `lk` a lock was held (`hub.state hub.rs:429 wait 1.2 ms hold 0.04 ms`).

To find a bug, follow one request by its `#id` from `->` to its `<-`
reply, and the events after it on the same thread. Quote at most 15
lines: the request, the reply or error, and the line where things went
wrong. Errors are red on a terminal.

## Limits

Bodies are cut at 32 KiB and secrets replaced by the server; a
`session.open` reply is shown by its size (`transcript_events`), not its
transcript. A slow reader gets `!!  lost N records` instead of being
disconnected. Claude's lines carry its pid, not the thread, so
`--session` leaves them out, as it does plugin entries. A plugin entry
names the plugin and its time, never what it was given or said.
