# H7 threat model

This file is for automated security scanning. SECURITY.md has the
user-facing version; docs/plugins/core-and-plugins.md defines what core
must guarantee.

## What H7 is

H7 is a local front end for agent CLIs, mainly Claude Code, written in
Rust.

- One `h7-server` runs per user and H7 home (`~/.h7`, or `H7_HOME`). It
  starts the user's own `claude` CLI, parses its stream-JSON output, holds
  the approval gate, reads Claude Code's chat files, and runs Luau plugins.
- Clients reach the server only over a local pipe: a named pipe on Windows
  (owner-only DACL), a Unix socket in the H7 home elsewhere (mode 0600). The
  server opens no network port.
- Clients: the full-screen TUI (`clients/tui`, TypeScript on Bun) and the
  `h7` launcher. The wire protocol is in `protocol/`.
- Plugins are Luau source run by the server in a sandbox, with permissions
  the user grants. They come from the registry (`plugins/` in this
  repository, via `h7 plugin install`) or from `scripts` in the H7 home. A
  folder's `.h7/scripts` never load, trusted or not.
- H7 holds no model credentials. Claude Code signs in and keeps its own;
  H7 never reads, stores or forwards them.

## Where untrusted input enters

1. **Claude CLI output.** Everything `claude` prints (stream JSON, tool
   calls, tool inputs, text) is shaped by the model and by whatever the
   model read: web pages, repository files, tool output. Treat it as
   attacker-controlled. Parsers: `server/backends/claude` (`parse.rs`,
   `wire.rs`) and `server/backends/contract` (`lenient.rs`). The same goes
   for Claude Code's chat files that `server/backends/claude/src/history`
   reads, and for the experimental Codex and ACP backends
   (`server/backends/codex`, `server/backends/acp`).
2. **Plugin code.** A plugin is untrusted code inside the sandbox
   (`server/h7-lua`). It has no file, process or network access of its own:
   no `load`, `loadstring`, `getfenv`, `setfenv` or standard `require`, and a
   read-only shared world. Anything that reaches outside goes through the
   `h7.*` API, and the parts that matter need a permission the user granted
   (`model`, `run`, `agents`, `presence`, `bypass`, `swap`, `network`). Every
   call has a time budget; a plugin that keeps failing is turned off.
3. **A repository's `.h7/` folder.** Cloning or opening a folder grants
   nothing. Its `.h7/scripts` never load. Trusting the folder
   (`trusted.json` in the H7 home, `server/h7-core/src/home.rs`) covers only
   its `.claude` settings and `.mcp.json`. Folder configuration may only
   narrow: never add an allow rule, a permission or a host. Approvals and grants are stored in the H7
   home, never read from a repository.
4. **Other local users.** They must not be able to open the pipe or socket
   (`server/h7-server/src/listener.rs`), or read or plant files in the H7
   home, lock files or the lock directory, to drive Claude as this user.
5. **The network, through `h7.http`** (`server/h7-server/src/net.rs`,
   `server/h7-lua/src/http.rs`, `server/plugins/host/src/manifest/hosts.rs`). Requests
   go only to hosts the plugin declared and the user approved, checked on
   every redirect. Bare and wildcard hosts never reach loopback, private,
   link-local or metadata addresses: names are resolved once and the
   connection is pinned to the checked addresses (no DNS rebinding). Proxy
   variables are ignored. Cross-origin redirects drop credentials. Secret
   settings go only to the hosts their setting names, and a plugin never
   sees their value.
6. **Downloads.** `install.py` and `packaging/h7up` install H7 and `h7 update`
   replaces it; release archives are checked against the release's
   SHA256SUMS. `packaging/h7pkg` installs plugins and checks each against the
   content hash in the registry index; it will not overwrite files the user
   changed or ones it did not install without `--force`.
7. **The dispatch bot** (`.github/workflows/dispatch-bot.yml`,
   `.github/scripts/dispatch_bot.py`). It acts on public issues, pull
   requests, reviews and comments with a GitHub App token that can merge. No
   job checks out pull request code, and values from events reach the
   script only through `env`. Only people with write access count as
   approvers. Other workflows under `.github/workflows` that read event data
   are in scope the same way.

## Key invariants

- **The approval gate.** A tool request is auto-allowed only if core's typed
  match (`Rule::allows`, `server/h7-core/src/rules.rs`, `gate.rs`) finds a
  rule the user made: a "don't ask again" click, or an entry in their home
  `config.toml` `[approvals] allow`. Every approvals hook must have returned
  pass, in time, and none may be lost to faults. **A plugin can turn any
  request into Ask or Deny; it can never turn anything into Allow.** A hook
  that errors or overruns counts as Ask. A plugin cannot add a scope core
  did not offer. Claude Code's own permission logic runs first and H7 never
  lowers it.
- **Answers come from the user.** An approval is answered once and matched
  to its tool call; answer keys are ignored for one second after a card
  appears. "Don't ask again" lasts for the live session and is never
  written to Claude Code's settings. Approvals are off only for a plugin the
  user granted `bypass`.
- **The sandbox holds.** Plugin code cannot read or write files, start
  processes, open sockets, reach another plugin's state, escape its budget,
  or crash the server, except through a granted `h7.*` verb.
- **Consent.** Each permission and each network host is asked once per
  plugin, keyed by the plugin's identity and origin, and stored in the H7
  home. An update that adds a permission or host asks again.
- **Folder trust.** Nothing in a repository runs or widens anything until the
  user trusts that folder, and even then it may only narrow.
- **Secret scrubbing.** Text that leaves the machine (bug reports,
  `/dispatch` issues, drift reports) goes through the scrubber
  (`server/h7-lua/src/scrub.rs`, `server/h7-lua/lua/scrub.luau`): no home paths, user
  names, emails, tokens, keys or account ids. Text that could not be
  scrubbed must not be used.
- **Local only.** No network listener; the pipe or socket is owner-only.

## Components that matter most

Most: `server/h7-core` (gate, rules, run, config, home), `server/h7-lua`
(sandbox, consent, budgets, http, secrets, scrub), `server/h7-server`
(listener, net, plugins, requests, conn), `server/backends/claude` (parsing
Claude's output and launching it), `server/plugins/host` (plugin manifests and
hosts), `packaging/h7pkg`, `packaging/h7up`, `install.py`, `.github/workflows`.

Less: `server/notify`,
`server/discord`, the experimental backends (`server/backends/codex`,
`server/backends/acp`), `clients/tui` (it renders what the server sends; terminal
escape injection from model text into the TUI is in scope).

Out of scope as targets: `devtools/` (test tools: fake-claude, h7-qa,
h7-snap, fuzz), `site/`, `docs/`, `qa/`, test fixtures.

## How to exercise it

- `cargo test --workspace` runs every Rust test; the image has them built.
  `cargo nextest run` uses `.config/nextest.toml`. Chaos-hook tests:
  `cargo test -p h7-core -p h7-server --features h7-server/testkit`.
- Tests never run the real `claude`: `target/debug/fake-claude` replays
  recorded output from `server/backends/claude/tests/fixtures`. Do not install or
  call the real CLI; there is no network in the scan anyway.
- Run a server: `H7_HOME=$(mktemp -d) H7_LOCK_DIR=$(mktemp -d)
  target/debug/h7-server`, with `config.toml` in that home pointing
  `[backends.claude] program` at `target/debug/fake-claude`. Never use
  `~/.h7`.
- Protocol scenarios: `target/debug/h7-qa run protocol/conformance
  qa/scenarios/smoke` (build it with `cargo build -p h7-qa`).
- Fuzz targets are in `devtools/fuzz/fuzz_targets` (Claude output lines,
  lenient JSON, rules, scrub) and `devtools/h7-fuzz-targets`.
- TUI: `cd clients/tui && node_modules/.bin/bun test`. With
  `H7_SERVER=/src/target/debug/h7-server` and a temp `H7_HOME`, its
  end-to-end tests run against the real server.
- Python tools: `python3 -m unittest discover -s tools`.
- Example plugins: `plugins/` and `server/h7-lua/tests`.

## Out of scope

- Anything the user explicitly approved: a tool call they allowed, a
  permission they granted a plugin, a folder they trusted, a permission mode
  in which Claude Code does not ask (such as `bypassPermissions`).
- What a plugin does within the API and the permissions it was granted.
- Claude Code's own logic: its permission checks, sandbox, hooks, MCP
  servers and credential handling.
- Code already running as the same user. It can open the pipe and answer
  approvals, like `h7` does.
- Plugins that act for the user by design, such as `dispatch` running an
  agent in bypass mode in its own worktree. A leak of secrets through
  their scrubbing is in scope (medium).

## How we rate severity

- **Critical:** a bypass of the approval gate (anything auto-allowed without
  a user-made rule, or a plugin or folder turning a request into Allow); a
  sandbox escape giving plugin code file, process or network access without
  the permission; code execution from Claude output, a chat file or an
  untrusted folder; another local user taking control of the server.
- **High:** using a permission or host the user never granted; a folder's
  `.h7/` widening anything or running before trust; reaching a private or
  metadata address through `h7.http` with a bare or wildcard host; a secret
  setting reaching a host it was not set for; a plugin or update installed
  without a matching hash; theft of the dispatch App token or a merge
  without write-access approval.
- **Medium:** secrets or personal data leaving the machine past the
  scrubber; terminal escape injection that changes what an approval card
  shows; reading another plugin's storage; an approval answered by the
  wrong call.
- **Low:** local denial of service (crashing or hanging the server or a
  client), resource exhaustion by a plugin past its budget, information
  leaks to the same user, issues only in the experimental backends that need
  the user to enable them.

A finding with no realistic path from one of the inputs above is at most
low.
