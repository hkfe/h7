---
name: h7-bug
description: Turn an H7 crash or misbehaviour into a scrubbed bug report the owner can read and share, and read crash records. Use when h7-server or the window crashed, when the owner says "file a bug", or when a test leaves a crash record.
---

# h7-bug

## Rules

- Reports stay on the machine. Never file an issue yourself, never paste a report or a crash record anywhere: write the report and give the owner its path. `h7 bug --issue` asks a person in a terminal, and refuses without one.
- Never read or change the owner's `~/.h7` unless they ask; in tests use a temp `H7_HOME`.
- No console windows, no browsers.

## Crash records

`<home>/crashes/server-<id>.json` (a panic in h7-server; `recovered: true` when only a request's handler died), `kind: "unclean_exit"` (a server that ended without a clean stop, noticed at the next start) and `tui-<id>.json` (an uncaught error in the window). Owner-only files; the newest 20 are kept. Ids start with the UTC time, so they sort in time order.

## Write a report

```
h7 bug                 the newest crash, versions, plugins, config key names
h7 bug --list          the crashes on file
h7 bug --crash <id>    that crash instead
h7 bug --with-log      add the last 300 lines of server.log
h7 bug --out <file>    write there (default <home>/bug-reports/)
```

It prints the path, each section's size and what was redacted. Everything goes through the core scrubber after the home path and config values are taken out; if anything fails, nothing is written. Read the file before handing it over: say what it holds and what was redacted.

## In a test

`server/h7-server/tests/bug.rs` plants a crash, a secret and a home path in a temp home and checks none reach the report. `H7_CHAOS=request.panic=1` (a testkit build, see the h7-chaos skill) makes a real panic record.
