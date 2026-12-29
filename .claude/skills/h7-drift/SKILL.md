---
name: h7-drift
description: Check whether a new Claude CLI changed the stream-json H7 parses, offline, from saved recordings. Use when a "Claude CLI <x> released" issue is open, when the parser (server/backends/claude/src/parse.rs) starts reading a new field, or when a fixture changes.
---

# h7-drift

## Rules

- Never run the real `claude` yourself. Recording is the owner's job, on their machine, with their login: hand them the command and wait for the files.
- Recordings and fixtures hold no user names, home paths, emails, tokens or account ids (see `server/backends/claude/tests/fixtures/README.md`).
- One cargo build at a time, with `-j 2`. No console windows, no browsers.

## The fingerprint

```
python devtools/drift/drift.py fingerprint "server/backends/claude/tests/fixtures/*.jsonl" --out server/backends/claude/tests/fixtures/shape.json
python -m unittest discover -s devtools/drift -p "test_*.py" -v
```

`shape.json` is checked in: regenerate it whenever a fixture changes, and commit both.

## Compare a recording

```
python devtools/drift/drift.py fingerprint "<recordings>/*.jsonl" --out new.json
python devtools/drift/drift.py compare server/backends/claude/tests/fixtures/shape.json new.json
```

Use the same scenarios in both: a missing scenario looks like missing fields. `breaking` (exit 1) means a path in `devtools/drift/reads.toml` is gone or retyped: the parser must change. `new` and `cosmetic` need no code change.

## When the parser reads a new field

Add its path to `reads.toml` under the line's key (`"type|subtype=..."`, `|nested` for a subagent's stream events, `|tool=AskUserQuestion` for questions). `server/backends/claude/tests/it/reads.rs` fails when a quoted field name is missing, but it does not check the path or names built at run time: check those by hand.

## Replay

```
cargo run -q -p h7-backend-claude --example replay -- server/backends/claude/tests/fixtures/text.jsonl
```

Feeds each line to `h7_backend_claude::Parser` and prints one JSON event per line: what H7 makes of a recording.
