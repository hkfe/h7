# Claude CLI drift

Check saved stream-json stdout offline with `fingerprint` and `compare`.
Only `record` runs the real `claude`. The Python code needs Python 3.9+
and only the standard library. Run the commands from the repo root.

## Record (owner only)

This uses your Claude login and costs about ten small Haiku calls for
the full set. Run it in a terminal. It refuses if `CI` is set (even to
an empty value) or stdin is not a TTY. Only `y` or `yes` at the prompt
starts a run. There is no override.

```
cargo build -p h7-server
python devtools/drift/drift.py record
python devtools/drift/drift.py record --scenario read_file
```

Use `--claude PATH` to select a CLI instead of `claude` on PATH. The
recorder looks for `h7-server` in `target/debug`, then `target/release`
(`.exe` on Windows). Use `--server PATH` for another build. It calls
only `h7-server scrub --json`, which reads stdin and exits.

Each scenario gets a fresh temporary working folder, hooks disabled
and a three-turn limit. Omit `--scenario NAME` to run all five.

| Name | Prompt and permission response |
| --- | --- |
| `plain_reply` | Say hello with no tools. |
| `read_file` | Allow Read on `probe.txt`, created by the recorder. |
| `write_file` | Allow Write to create `written.txt`. |
| `deny_bash` | Deny the Bash request to write `declined.txt`. |
| `first_option` | Answer each AskUserQuestion question with its first option. |

In `scenarios.toml`, use a fresh `[name]` distinct from every fixture
stem. Keep `messages = ["first prompt", "next prompt"]` on one line.
The recorder sends each message after the previous result. Each
`tools.Write = "allow"` or `tools.Bash = "deny"` entry adds the tool to
`--tools` and sets its response to `can_use_tool`. Unlisted requests
and Read or Write requests outside the scratch folder are denied and
make the run inconclusive.

### Local output and report

The recorder uses the version from `claude --version` and replaces that
scenario's files under `devtools/drift/out/<version>/` on a rerun.

- `<name>.raw.jsonl` is the original stdout. **Keep it private.**
- `<name>.jsonl` preserves JSON types. The recorder replaces the scratch
  folder with `REDACTED_PATH` and assigns UUIDs `uuid-1`, `uuid-2`, etc.
  in first-seen order across the run. It passes each scenario as one
  JSON array to the scrubber so it can recognize names across lines.

Git ignores both files. Review even the scrubbed copy for private text,
partial tool inputs, signatures and local inventories. The recorder
never promotes recordings to fixtures. Promotion requires a separate
reviewed pull request.

Only the sanitized files from this invocation are fingerprinted against
`server/h7-claude/tests/fixtures/shape.json`. The report uses the
`compare` severities below and treats a new `control_request` subtype as
`breaking`. It checks the groups observed in this run. A sample need
not include every known type of a field, items in an empty array, a
thinking delta or a tool error when no denial was requested. Use the
offline comparison for complete recordings with matching coverage.

Exit 0 means no breaking changes, 1 means breaking changes, and 2 means
refused, cancelled or `inconclusive` (including incomplete output or a
failed scrub). Inconclusive takes precedence over breaking.

## Fingerprint

Regenerate the fixture baseline and check it. Recorder tests use temporary
fake CLI and server scripts.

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
