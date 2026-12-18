# Claude CLI drift

Check saved stream-json stdout offline. The recorder that runs the real
`claude` is a separate, owner-run tool, outside this change.

## Fingerprint

Run these from the repo root to regenerate the fixture baseline and
check it. They need Python 3.9 or newer and only the standard library.

```
python devtools/drift/drift.py fingerprint "server/h7-claude/tests/fixtures/*.jsonl" --out server/h7-claude/tests/fixtures/shape.json
python -m unittest discover -s devtools/drift -p "test_*.py" -v
```

`fingerprint` takes one or more JSONL files. Omit `--out` for stdout.
It groups lines by `type`, `subtype`, `event.type` on stream events
(and `nested` for a subagent's, with a `parent_tool_use_id`),
`request.subtype` on control requests (and `tool=AskUserQuestion` for
questions), the sorted, distinct block types in `message.content`, and
`many=text` when there is more than one text block. Each group lists the paths and JSON types
seen at least once, e.g. `message.content[].text:string`. A `*` stands
for a model name in `modelUsage` or `model_usage_since_last_result`, or
a call id in `wire_tool_inputs`.

## Compare

Use the same scenarios in both recordings. A missing scenario can look
like a missing field.

```
python devtools/drift/drift.py fingerprint "recordings/*.jsonl" --out new.json
python devtools/drift/drift.py compare server/h7-claude/tests/fixtures/shape.json new.json
```

- `breaking` means a path H7 reads disappeared or its set of types changed.
- `new` marks an added key or path.
- `cosmetic` marks a removed or retyped path H7 ignores.

The exit code is 1 for any breaking change, otherwise 0.

`reads.toml` lists the paths H7 reads. A line gets its type's paths
plus the matching entries, e.g. `system` and `system|subtype=init`.
In mixed user messages H7 skips text blocks and reads tool results.
Keep each entry in the form `"key" = ["path", ...]` with JSON arrays
so Python 3.9 can read it. Update it with the parser. The Rust test
`server/h7-claude/tests/reads.rs` checks literal field names only.
Check the full paths and indirect lookups by hand.

## Replay

```
cargo run -q -p h7-claude --example replay -- server/h7-claude/tests/fixtures/text.jsonl
```

Omit the file to read stdin. The example feeds each line to the same
`h7_claude::Parser` and writes one JSON line per event. It starts no
CLI and discards control replies.

## Limits

`server/h7-claude/tests/reads.rs` checks only that every field name the
parser quotes (`["name"]`, `.get("name")`) appears somewhere in
`reads.toml`. It does not check the path a name sits on, names the
parser builds (`usage[k]`), or entries the parser no longer reads: a
change to `reads.toml` still needs a look at `parse.rs`.

## Watch

`.github/workflows/claude-version-watch.yml` runs every day. When npm
has a newer `@anthropic-ai/claude-code` than the newest "Recorded with"
version in `server/h7-claude/tests/fixtures/README.md`
(`devtools/drift/watch.py`), it opens or updates one issue labelled
`drift`. It never runs `claude`. After recording new fixtures, update
that column and close the issue.
