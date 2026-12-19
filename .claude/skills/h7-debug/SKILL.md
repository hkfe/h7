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
- No attribution lines in commits or pull requests.

## Run

A server for the session, then the tap. From a clone, after
`cargo build --locked -p h7-server -p fake-claude -j 2`:

```
set H7_HOME=%TEMP%\h7-debug-home          (cmd.exe)
export H7_HOME=$(mktemp -d)               (bash)
target/debug/h7-server debug clients
target/debug/h7-server debug --kind wire --type "session.*" --count 50
```

`h7 debug ...` does the same through an installed H7. It needs the server
to be running (it never starts one) and to be 0.3.0 or newer.

- Narrow it: `--session ID`, `--conn N` (from `debug clients`),
  `--client-kind tui,qa`, `--kind in,out,wire,life,log`, `--type GLOB`,
  `--grep TEXT`. Lists may repeat or be comma-separated.
- `--count N` stops after N records, so a background run ends by itself.
- `--json` prints records as JSON lines, for tools.
- `--out FILE` also records to FILE (JSON lines, flushed per record).
- `debug view FILE [filters]` reads a recording back.
- `debug state` is the server and every client, as JSON.

## Read a trace

Each line is `time(UTC)  conn kind  thread  mark  message`:

- `->` a line a client sent, `<-` a line the server queued for it;
- `**` a client connected, said hello (its declaration) or left;
- `..` a `server.log` line, `!!` records this tapper missed.

To find a bug, follow one request by its `#id` from `->` to its `<-`
reply, and the events after it on the same thread. Quote at most 15
lines: the request, the reply or error, and the line where things went
wrong. Errors are red on a terminal.

## Limits

Bodies are cut at 32 KiB and secrets replaced by the server; a
`session.open` reply is shown by its size (`transcript_events`), not its
transcript. A slow reader gets `!!  lost N records` instead of being
disconnected. Claude's own stdin and stdout and plugin calls are not
tapped yet.
