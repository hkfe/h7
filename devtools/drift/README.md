# Claude CLI drift

Check saved stream-json stdout offline with `fingerprint` and `compare`.
Only `record` runs the real `claude`. The Python code needs Python 3.9+
and only the standard library. Run the commands from the repo root.

## Record (owner only)

This uses your Claude login and costs about sixteen small Haiku calls for
the full set. It requires a TTY on stdin and refuses to run when
`CI` or `GITHUB_ACTIONS` has a non-empty value. Only `y` or `yes` at
the prompt starts a run. There is no override.

```
cargo build -p h7-server
python devtools/drift/drift.py record
python devtools/drift/drift.py record --scenario read_file
```

Use `--claude PATH` to select a CLI instead of `claude` on PATH. The
recorder looks for `h7-server` in `target/debug`, then `target/release`
(`.exe` on Windows). Use `--server PATH` for another build. It calls
only `h7-server scrub --json`, with `--name` for the login name, home
folder name and full home path.

Each scenario gets a fresh temporary working folder and a three-turn
limit. Hooks and session persistence are disabled. The recorder allows
15 seconds for `--version` and 180 seconds per scenario. Omit
`--scenario NAME` to run them all. `--scenario` can be given more than
once.

| Name | Prompt and permission response |
| --- | --- |
| `plain_reply` | Say hello with no tools. |
| `read_file` | Allow Read on `probe.txt`, created by the recorder. |
| `write_file` | Allow Write to create `written.txt`. |
| `deny_bash` | Deny the Bash request to write `declined.txt`. |
| `first_option` | Answer each AskUserQuestion question with its first option. |
| `steer_mid_turn` | Allow one Bash call; a second user line goes in while it waits. |
| `steer_then_stop` | As `steer_mid_turn`, then deny the call and stop the turn; a follow-up asks for the steered line's word. |
| `steer_while_running` | A second user line goes in while the allowed command runs. |
| `steer_while_replying` | A second user line goes in while the reply is written. |
| `steer_running_stop` | As `steer_while_running`, then stop the turn; the same follow-up. |

### Steering

A scenario with `steer = "..."` sends that user line while the turn
waits on its first tool request, before H7 answers it. The answer waits
until the CLI has been quiet for 2 seconds, as a user takes a moment.
The line must ask for the word `pineapple`. The report adds `steer: <name>: proven` when
the run has one result whose text has the word (the CLI took the line
into the running turn), and `not proven` otherwise (for example two
results: it answered the line as a turn of its own). After the last
expected result stdin stays open until the CLI has been quiet for 15
seconds, as H7 keeps it open, so a turn the steered line starts only
then is counted too. While
`STEER_SINCE` is `None` this does not change the exit code. Once it is
set, H7 steers that version and every later one, so `not proven` is
reported as `breaking` (exit 1): turn steering off (`STEER_SINCE = None`)
until a newer recording proves it again.

With `stop = true` as well, the recorder sends an `interrupt` right
after the answer, as No or Esc on the card does in the TUI (Ctrl+C on
the card says no first too). The scenario needs a second message, sent
after the stopped turn ends, that asks for the steered line's word and
does not name it. That run is proven when it has exactly two results
and the second names the word: the steered line starts no turn of its
own after the stop, and it was not lost.

H7 steers Claude Code only after both are proven. To turn it on, promote
reviewed `steer_mid_turn.jsonl` and `steer_then_stop.jsonl` recordings to
`server/h7-claude/tests/fixtures/steer.jsonl` and `steer_stop.jsonl`,
and set `STEER_SINCE` in `server/h7-claude/src/steer.rs` to the version
they were recorded with. `cargo test -p h7-claude --test steer` replays
them and fails if they do not prove it.

`steer_at = "running"` sends the line 1.5 seconds after the tool was
allowed, and `steer_at = "replying"` at the reply's first words; with
`stop = true` the interrupt goes 1.5 seconds after the line. Every user
line carries an id, and the report has one `steer:` line per scenario
that says what the CLI told of them: each turn's end with its
`queued_turn_count`, and each message's states.

In `scenarios.toml`, use a fresh `[name]` distinct from every fixture
stem. Keep `messages = ["first prompt", "next prompt"]` on one line.
The recorder sends the next message only after a `success` result
without an error. Each `tools.Write = "allow"` or `tools.Bash = "deny"`
entry adds the tool to `--tools` and sets its response to
`can_use_tool`. The run is inconclusive if any listed tool never requests
permission. `tools.Read = "auto"` is allowed if asked but may run without
asking, as Claude 2.1.353 does for reads in its own folder. The recorder denies unlisted tools and Read or Write requests
outside the scratch folder. These also make the run inconclusive.

### Local output and report

The recorder uses the version from `claude --version` and replaces that
scenario's files under `devtools/drift/out/<version>/` on a rerun.

- `<name>.raw.jsonl` is the original stdout. `<name>.raw.stderr` holds
  diagnostics from the CLI and scrubber. The version check writes to
  `out/version.raw.stderr`. **Keep all raw files private.**
- `<name>.jsonl` preserves JSON types. The recorder replaces the scratch
  folder with `REDACTED_PATH`, the home folder with `~` and UUIDs with
  `uuid-1`, `uuid-2`, etc. in first-seen order across the run. It scrubs
  keys and values together; plain field names such as
  `cacheCreationEphemeral5mInputTokens` skip the secret check, which would
  otherwise turn two of them into the same `<secret>`. Claude streams a
  tool's input in pieces, so when a block's joined text or partial JSON
  holds a UUID or either path, the whole text moves into the block's first
  delta and the rest become empty, so it is masked. If anything still
  remains, the run is inconclusive and the recorder skips writing the
  scrubbed file.

Git ignores these files. Review even the scrubbed copy for private text,
partial tool inputs, signatures and local inventories. The recorder
never promotes recordings to fixtures. Promotion requires a separate
reviewed pull request.

Only the sanitized files from this invocation are fingerprinted against
`server/h7-claude/tests/fixtures/shape.json`. The report uses the
`compare` severities below. A missing type, a new `control_request`
subtype or a changed discriminator that replaces a group H7 reads
counts as `breaking`. The recorder compares groups within each observed
type. A sample need not include every known type of a field, items in
an empty array, a thinking delta or a tool error when no denial was
requested. Use the offline comparison for complete recordings with
matching coverage.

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
A `*` part in a listed path matches any one part, e.g. any window
name in `rate_limit_info.unifiedWindows.*.resetsAt`.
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
has a newer `@anthropic-ai/claude-code` than the newest version in
`server/h7-claude/tests/fixtures/README.md`, from its "Recorded with"
column or its "Last drift check" line (`devtools/drift/watch.py`), it
opens or updates one issue labelled `drift`. It never runs `claude`.
After a check with no breaking changes, update that line; after
recording new fixtures, update the column. Then close the issue.
