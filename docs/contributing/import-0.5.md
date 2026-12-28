# The 0.5 import: what it carries

Sources read: `git show 18c561f0:<path>` (the commit before #1544) of
`server/h7-server/src/kept.rs` (threads.json, backend-threads.json,
closed-threads.json, transcript snapshots), `server/h7-core/src/home.rs`
(config.toml, chats.json, rules.json, trusted.json), `server/h7-lua/src/secret.rs`
and `settings.rs` (secrets.toml, plugin settings), `server/h7-server/src/plugins_v2/`
(scripts/, lock.json, consent.toml), `protocol/rust/src/event.rs` (the 0.5
`h7_protocol::Event` still in the workspace).

#1524 moves every 0.5 entry of the home into `<home>/backup-0.5-<secs>/` on
the first 0.6 start. The importer reads only that folder and never changes it.

Every 0.6 start then writes `<home>/home-0.6.toml`. A home with it (or with
another entry only 0.6 writes: `store/`, `node.toml`, `imports/`,
`clients.toml`) is a 0.6 home. If 0.5 runs in it again (a downgrade) and
0.6 starts after, only the entries only 0.5 writes move into a new backup
(`chats.json`, `server.lock`, the thread lists, `transcript-*.json`,
`rules.json`, `trusted.json`, `consent.toml`, `scripts/`, `plugin-data/`,
`tools/`, `server.log`; `boot::OLD_ONLY`), and the importer imports the
threads 0.5 kept meanwhile. No 0.6 file moves: names both write
(`config.toml`, `secrets.toml`, `logs/`, `crashes/`, `types/`) stay.

## 0.5 home layout

| 0.5 file | What it holds |
|---|---|
| `threads.json` | `{epoch, threads:[Kept]}`: Claude threads (metadata only; the chat is in `~/.claude/projects/<key>/<chat_id>.jsonl`) |
| `backend-threads.json` | same shape: Codex threads and threads that changed agent, each with `transcript_file` |
| `closed-threads.json` | same shape: closed Codex or swapped threads, still listed in 0.5 |
| `transcript-<sha256>.json` | a JSON array of `h7_protocol::Event` (H7's own transcript of a thread) |
| `chats.json` | `{chat_id: {name, named_by, pinned, plugins:{..}}}` per chat |
| `rules.json` | `{format, folders:{key:[Rule]}, global:[Rule]}` "don't ask again" rules |
| `config.toml` | `claude`, `model`, `permission_mode`, `effort`, `[approvals] allow`, `[plugins.allowed]`, `[plugins.<name>]` settings, `[hooks]`, `[thinking]` ... |
| `secrets.toml` | `[plugins.<name>] key = "value"` plugin secrets |
| `trusted.json` | folders trusted for their own `.claude` settings, plugin dev grants |
| `consent.toml` | plugin consent (v2 plugins) |
| `scripts/`, `scripts/lock.json` | installed 0.5 Lua plugins and their lock |
| `plugin-data/` | 0.5 plugin storage |
| `tools/`, `types/`, `logs`, `server.log`, `crashes/`, `server.lock` | runtime files |

Kept (one thread): `id` (`s{epoch}-{n}`), `backend` (default claude), `chat_id`,
`cwd`, `model`, `mode`, `effort`, `title`, `background`, `plugin_bypass`,
`interrupted`, `rules:[Rule]`, `aliases`, `cost_usd`, `since_ms`, `fork`,
`sends` (receipts), `settle`, `warning`, `queued:[{id,rev,text,images,send_id}]`,
`queue_next`, `env`, `swap`, `transcript_file` (or a legacy inline `transcript`).

There are no client keys or pairings in 0.5 (local pipe only).

## Mapping

Each imported thread is one new 0.6 log at `<node>/thread/v05-<id>`, written
whole by `LogStore::import_thread` (seq from 1, `prev_hash` chain from
`genesis_hash`, original times kept), then `Store::rebuild_index`. Payloads are
made by the live encoders: `h7_threads::state::encode_created` for
`thread.created`, `h7_backend_services::SchemaCodec` (`kind` + `encode_as`)
for every backend record, `pb::thread::*Event` for `thread.rule_added` and
`thread.pinned`. Nothing derived (state tree, index rows, snapshots) is written by hand.

| 0.5 item | 0.6 home |
|---|---|
| Kept thread (threads.json, backend-threads.json, closed-threads.json) | thread log `thread/v05-<id>` (id: the 0.5 id, else a hash of backend and chat id). A thread in both lists: the later record wins, as in 0.5; a closed thread also held is imported once |
| `backend`, `cwd`, `model`, `mode`, `title` | `thread.created` (kind thread, chain = `root_limits(owner, None, isolation, now)`, as a new top thread) |
| `title` empty | chats.json `name`, else the first user message (cut to 80 chars), else "Imported chat" |
| `mode = bypassPermissions` | dropped: a plugin's bypass is not carried; the thread uses the default mode |
| `effort` | dropped: `thread.created` has no effort; set it again in the client |
| `background` (plugin started it) | `thread.created` `background = true` |
| `chat_id` | last entry `thread.session_started {session_id, model, cwd, mode}`, so the first message resumes the CLI chat (`--resume`) |
| Claude transcript (`~/.claude/projects/*/<chat_id>.jsonl`) | `thread.user_message`, `thread.text`, `thread.tool_call`, `thread.tool_result`, `thread.compacted`, `thread.task_ended`, with each line's own time. The CLI file is only read |
| H7 transcript snapshot (`transcript-*.json`, Codex and swapped threads) | `User` -> `thread.user_message`; `Text` -> `thread.text`; `Thinking` -> `thread.thinking`; `ToolCall` -> `thread.tool_call`; `ToolResult` -> `thread.tool_result`; `Notice` -> `thread.notice` |
| snapshot `Started`, `Status`, `SessionUpdated`, `Ended`, `Usage`, `TurnEnded`, `Todos`, deltas, approvals and questions | dropped: live state of a session that is over; turn costs are not counted twice |
| snapshot `Agent`, `AgentEvent` (subagents) | dropped: 0.5 kept no addressable subagent; their text is in the parent's tool results |
| text over 32 KiB in one entry | cut, with "[cut: N bytes]"; the CLI file or the backup has the whole |
| `rules` (session rules) | `thread.rule_added {scope: session, rule: spec}`; a rule 0.6 would not keep is dropped and counted |
| `queued` messages | dropped as messages (never sent twice); a `thread.notice` (warn, `h7/import05_queued`) lists their text so the person can send them again |
| `interrupted`, `warning` | a `thread.notice` (warn) saying the 0.5 turn was cut short / the warning text |
| transcript snapshot unreadable | thread imported without it; `thread.notice` (`h7/import05_transcript`) |
| `fork` not started (no chat yet) | imported as a thread with no session: the first message starts a new chat; the notice says what it forked |
| `aliases`, `sends` (receipts), `settle`, `queue_next`, `epoch`, `swap` history, `env`, `since_ms`, `cost_usd` | dropped: 0.5 server bookkeeping; 0.6 ids, message ids and dedupe are its own; usage comes from 0.6 turns |
| chats.json `name` | the thread title |
| chats.json `pinned` | `thread.pinned {pinned: true}` |
| chats.json `plugins` meta | dropped: 0.5 plugin data |
| Claude chats with no 0.5 thread | not imported: the 0.6 history service lists them from Claude's own files |
| `rules.json` | `<home>/threads/rules.json` (same `RulesFile` shape, checked with the 0.6 rules); written only when the 0.6 file is missing |
| `config.toml [approvals] allow` | 0.6 `config.toml [approvals] allow` (strings only; `{rule, by = "install:..."}` entries dropped: plugin installs are not carried) |
| `config.toml [plugins.<name>]` settings | `<home>/plugins/<name>/settings.toml`, the one place 0.6 keeps plugin settings (a value that file has already is kept). Every 0.6 start also moves a `[plugins.<name>]` table left in `config.toml` there once, with a comment in its place |
| `config.toml` `claude`, `model`, `permission_mode`, `effort`, `[hooks]`, `[thinking]`, `[plugins.allowed]` | dropped: 0.6 picks these per thread from the catalog; plugin grants are given again at install |
| `secrets.toml` (`[plugins.<name>]`) | the 0.6 `<home>/secrets.toml`, in the same `[plugins.<name>]` tables beside the vault's `[secrets]` (a value the 0.6 file has already is kept); only the plugin that owns one can have it sent, as a request header (`h7_svc_secrets::plugin_value`). The report names the plugins, never a value |
| `scripts/`, `lock.json`, `consent.toml`, `plugin-data/`, `trusted.json` | dropped: 0.5 Lua plugins do not run on the 0.6 plugin API; the report lists them to reinstall from the registry |
| `tools/`, `types/`, logs, crashes, locks | dropped: runtime files |

## Run, marker, failures

- When: `serve` after the store opens and before the state tree and kernel
  start, for every `<home>/backup-0.5-*` folder without a marker; or
  `h7-server import-0.5 <backup dir> [--home <dir>]` (runs again even with a
  marker; already imported threads are skipped).
- Marker and report: `<home>/imports/0.5-<backup folder name>.json`, written
  last. A crash before it means the next start runs again; threads already
  written are skipped (`import_thread` returns `NotEmpty` for them), so
  nothing is written twice.
- Partial failure: one thread that fails is reported with its code and the
  others go on. The run's result is a notice: `h7/import05_done` (info) or
  `h7/import05_partial` (warn, the failed items and why), raised through the
  node's notice sink, and the same lines in server.log. The backup is never
  changed or removed.
