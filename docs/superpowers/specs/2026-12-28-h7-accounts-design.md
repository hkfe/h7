# Several accounts of one provider, taking turns in one thread

Status: draft for the owner to decide on. Nothing here is built.
Date: 2026-12-28. Base: `swap06/thread-swap` at `90d776f75`.
Builds on: `2026-12-21-h7-backend-hotswap-design.md`.

How claims are marked:

- **[code]** Read in this checkout for this spec. Nothing was run.
- **[docs]** Read on the provider's public pages, or in Codex's public
  source, on 2026-12-28. Section 17 has the links.
- **[research]** From earlier research, not reopened. Reread the original
  before you rely on it.
- **[assumed]** Inference. Section 16 lists the ones that matter.

## 1. Summary

You add a second login once, in a terminal, and give it a name such as
"Work". In a thread, `/account work` moves the thread to that login, and the
next message brings the conversation along. `/account main` goes back: the
first login continues its own chat and gets only what it missed. The two
never work in the thread at the same time.

**Plugin or core? Core, with an optional read-only plugin later.** A plugin
alone cannot do it on 0.6 (section 3).

**An account is a second instance of a backend.** "Claude Code" stays
`claude`. The Work login is `claude.k7fm2q9x`: same program, same driver,
another login folder. Changing account is then the same operation as
changing from Claude to Codex, which the swap already does.

**Two things come before the accounts.**

1. *Your decision.* Work and personal logins side by side are Claude's
   documented use [docs]. Moving to a second subscription *because the first
   hit its limit* has the effect of getting past that limit, even by hand.
   OpenAI's terms forbid circumventing rate limits, and Anthropic's position
   is unclear [research]. This design allows the move by hand, never suggests
   it and never automates it (decision 1).
2. *Bugs in today's swap.* It loses a fork's earlier conversation, can lose a
   queued message, and can leave a thread that no longer moves after a crash.
   These also affect Claude to Codex, so they are fixed first (section 5).

## 2. Goals and limits

**Goals**

1. Stay signed in to several accounts of one provider.
2. Move a thread between them and back. What the swap hands over is the
   text of the conversation, cut to a fixed size. Whatever is left out is
   named.
3. Always show which account a thread is on.
4. Never send a thread's text to an account you did not agree to.

**Not in this design**

- Automatic rotation, or a "switch account?" offer at a limit.
- Accounts of different people. Both providers forbid sharing a login
  [research].
- Storing, reading, copying or linking tokens or login files.
- Opening one account's session under another account.
- ACP agents. They cannot resume a session, so they cannot be swapped to
  [research].

**What it does not protect**

- Agents run as your OS user. An agent with a shell can read every account's
  folder, as it can read your normal login today. It can also run
  `h7 account ...`, edit `accounts.toml` or pair a new client, and so switch,
  spend and forge your agreement. H7 makes such changes visible
  (section 6.7); it cannot prevent them. For a wall, use separate OS users
  or containers.
- H7 chooses the **folder**. The provider's program chooses the
  **credential**. Section 4.6 closes the known ways in which the two can
  differ and names those that stay open.

## 3. Core and plugin split

| Part | Where | Why |
|---|---|---|
| Account list and login folders | Core | Must survive restarts and work with every plugin off |
| Starting the CLI with the right login | Core | Plugins cannot set a process's environment [research] |
| Which account a thread is on; the move | Core | It belongs in the thread's log. A plugin's calls go only to `<node>/svc/<key>`; threads answer at `thread/<id>` [research] |
| The question before a conversation moves | Core | It protects you from plugins, so a plugin must not be the one asking |
| `/account` | Core command, beside `/help` and `/log` | Works without the unmerged plugin branches |
| `h7 account ...` | `h7-server` subcommand | The provider's login needs a real terminal. `h7 bug` passes through this way already |
| Name in the status line, picker, question | TUI and desktop | The host drops plugin status-line views [research] |
| A panel with accounts and their state | Optional plugin, later | Read only |

A later plugin may read names, providers and states with `accounts:read`. It
never gets a folder path. No plugin may add, remove or switch accounts, or
change the default. This rules out third-party "rotate at the limit" plugins.

## 4. How it works

### 4.1 One place sets the login

A new `AccountFactory` in `server/threads/src/host.rs` wraps a backend's
factory. `manifest()` returns the base manifest with the account's id and
name. `start()` copies the `SessionStart`, adds the account's environment
and calls the inner factory.

`heat` gives the start to `factory.start(&start)` and keeps the **original**
in the session [code], so H7 itself never writes the environment or the
folder to the log.

One **resolver** turns an id into a factory: an exact match first; otherwise
it splits at the first `.` and wraps the base factory with the entry from
the account list. `BackendHost` holds it, and so does the process pool's
`HostPrestart`, which today has its own copy of the factory map and looks
for exact matches [code]. The map is fixed at start [code]; the resolver
reads the list on each use, so a new account needs no restart.

Two kinds of start do **not** pass through it:

- **The model probe** has its own factories (`offer_providers`) [code]. It
  stays on the main login.
- **Helper calls** (`backends.complete`: titles, summaries) build their own
  launch and use the backend `claude` by default [code,
  `origin/core06-plugin-usage`]. Section 7.8 says what happens to them.

### 4.2 Ids

- Main login: `claude`, `codex`. Unchanged, so old threads need no migration.
- Added account: `<backend>.<8 random letters and digits>`.

A `.` is legal in an address but not in a manifest id [code], so an account
can never clash with a backend shipped later. The id holds no part of the
name, because it reaches the log, paired devices and folder paths. Ids are
never reused: removing "Work" and adding a new "Work" cannot move old threads
to the new login.

People see names. Ids appear only in the log and in error details.

### 4.3 What already works because the id is a backend id [code]

- `Swaps.earlier` is a map by backend, so each account keeps its own session.
- The "already there" check, `handed_over` and `PoolKey` compare that string.
- `created`, `swapped` and the replicated thread node already carry it.
- **A server that has the swap but not the accounts fails safely**: it
  reports an unknown backend. A server from before the swap does not: it
  skips `thread.swapped` and would open the latest session under Main. So
  the swap (PR 1) must be in the first 0.6 release. No 0.6 version is tagged
  yet.

### 4.4 The account list

`<H7_HOME>/accounts.toml`, owner-only, written whole and atomically under a
file lock:

```toml
version = 1
home = "/Users/me/.h7"          # where this file was made

[default]
claude = "claude.k7fm2q9x"      # new threads; absent = the main login

[main]
claude = ""                     # Main's folder variable; "" = not set

[[account]]
id = "claude.k7fm2q9x"          # permanent
name = "Work"                   # can be changed
folder = "/Users/me/.h7/accounts/claude.k7fm2q9x"
made_by_h7 = true
ready = true                    # you confirmed the login
login = 1                       # counts logins
removed = false                 # kept, so old threads can show the name

[[agreed]]                      # you agreed that text may go from -> to
from = "claude"
to = "claude.k7fm2q9x"
```

- No token, email or organisation is stored.
- `folder` is absolute and passed on byte for byte, because Claude ties its
  macOS Keychain entry to the folder [docs].
- **The marker.** `h7 account add` writes one small file, `.h7-account`, into
  the folder. It holds the account id. H7 starts nothing in a folder without
  the matching marker. "The folder exists" is not enough: when a disk is not
  mounted, its empty mount point does exist, and the CLI would fill it.
- **A copied or moved home.** If the current `H7_HOME` differs from `home`,
  every added account counts as missing. Otherwise a test copy of `~/.h7`
  would use, and could sign out, the real accounts. `h7 account folder`
  (section 7.6) is the way out.
- Names have 1 to 32 characters, no control characters, and are unique per
  provider ignoring case. Reserved: `main`, `default`, `fresh`, `add`,
  `agree`, `all`, `login`, `remove`, `rename`, `list`, `folder`, `status`.
- The server rereads the file when it changes, and looks for a change every
  few seconds, so that removing an account also stops idle processes. A file
  it cannot read is never treated as empty and never overwritten.

### 4.5 Main

Main means "leave the environment as the server has it". Setting
`CLAUDE_CONFIG_DIR=~/.claude` instead could select a different, empty
Keychain entry on macOS [research].

But the server inherits the environment of whatever started it: the TUI
starts it without an environment of its own, and the desktop app passes your
login shell's [code]. Started from a shell with
`CLAUDE_CONFIG_DIR=~/.claude-work`, or from inside a thread on Work, "Main"
would silently be another login. So, once a provider has an added account:

- H7 keeps the value Main's folder variable had when that account was added.
- If the server starts with another value, Main of that provider is refused
  with `h7/account_main_changed`. Nothing is sent. You restart H7 from your
  usual shell, or accept the new folder with `h7 account main claude`, which
  also deletes the agreements that name Main.
- A Main folder that is a registered account's folder can never be accepted.

With only one login nothing changes.

H7 cannot see a plain `/login` or `codex login` that puts another person into
Main's folder (decision 6).

### 4.6 What each provider needs

An optional table in `backend.toml`, so core names no agent. A backend
without it has only its main login. The manifest refuses unknown fields
[research], so parser and files change together.

| | Claude | Codex |
|---|---|---|
| `folder_env` | `CLAUDE_CONFIG_DIR` | `CODEX_HOME` |
| `login`, `logout` | `auth login`, `auth logout` | `login`, `logout` |
| `status` | `auth status` | `login status` |
| `login_files` (section 11) | `.credentials.json` | `auth.json` |
| `set_env` | `ANTHROPIC_CONFIG_DIR` = `<folder>/anthropic` | none |
| `clear_env` | `ANTHROPIC_*`, `CLAUDE_CODE_USE_*`, `CLAUDE_CODE_OAUTH_*`, `CLAUDE_CODE_SKIP_*_AUTH`, `CLAUDE_SECURESTORAGE_CONFIG_DIR`, `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` | `CODEX_*`, `OPENAI_*` |
| `keep_env` | `CLAUDE_CODE_USE_POWERSHELL_TOOL` | to be reviewed (certificates, logs) |

These rules apply to added accounts only; Main is never touched.

- **Clearing goes by prefix**, with a short reviewed list of names to keep. A
  list of names to clear is always too short: it misses the variables that
  name a model, custom headers (which can carry a company gateway's secret)
  and the newer cloud switches [docs].
- **`ANTHROPIC_CONFIG_DIR`.** Claude keeps some logins as "profiles" in
  `~/.config/anthropic`, outside its own folder. A federation profile there
  outranks the folder's login. After a login expires, requests can go to a
  saved profile, "billed to its organization" [docs]. Giving each account
  its own profile folder should close this. Hand test 5 checks it.
- **`h7 account add` refuses `--console` for Claude** until hand test 5
  passes. A Console sign-in without an API key is stored in that shared
  place and signs you out of "any claude.ai login stored on the machine"
  [docs], which may include Main.
- **One function builds the environment** for sessions, helper calls, login,
  logout, status and `--print`. Otherwise "login saved" could describe a key
  in your shell. H7 prints the names, never the values, of the variables it
  leaves out.
- Programs the agent runs in that thread do not see these variables either.
  A test suite that needs `ANTHROPIC_API_KEY` works on Main, not on Work.

**What stays open: settings files.** A project's or the account folder's
settings can set `apiKeyHelper`, or an `env` block with an API key, a base
URL or custom headers. Such a key outranks the login [docs], and its owner
pays while the status line says Work. Before a move, and before each new
process on an added account, H7 looks in the project's settings files and in
the account folder's own for these names. If it finds one, it asks, as in
section 7.3:

`This project's .claude/settings.json sets apiKeyHelper. Requests may be paid by that key, not by Work.`

The answer is remembered for that account and folder. A key that appears
later is asked about before the next message. Managed settings on the machine
are not checked.

### 4.7 Resume or handoff

| Case | What happens |
|---|---|
| First time on an account | New session. The next message carries the conversation as text |
| Back on an earlier account | Its own session resumes and gets only what it missed |
| Back, nothing said meanwhile | It resumes; nothing extra is sent |
| The provider says its earlier session does not exist | A new session on the **same** account gets everything |
| Any other failed start | The earlier session is kept; the error is shown |

The last two rows change today's rule, where any two unexpected exits give up
the earlier session [code: `RESUME_TRIES`]. An expired login, a forced
organisation or an unreadable folder also makes the CLI exit, and none of
them means that the session is gone. Each driver must therefore report
"session not found" as its own error.

**One folder's session is never opened under another folder.** That promise
is about folders, not about people: H7 cannot see who signed in. Section 7.1
asks you to confirm each login. Claude itself refuses to continue a session
under another sign-in in `-p` [docs]. H7 shows that refusal and never passes
`--allow-account-switch`.

The cost: the first message after a move sends the text again without the
provider's cache, up to 60,000 characters [code].

### 4.8 What a move keeps

| | To another provider (today) | To another account, same provider |
|---|---|---|
| Model | dropped | kept **only if you chose it**, unless one is named |
| Mode | only `default`, `acceptEdits`, `plan` | same rule |
| Approvals for this thread | cleared | cleared |
| "Always" rules for a folder, everywhere, or in `config.toml` | still apply | still apply (decision 4) |
| Images of earlier messages | not sent; the notice says how many | same |

**Model.** Today the state holds one model, and the CLI's own report
overwrites it [code]. A plan's default would look like your choice and be
forced on the other plan. The state must keep the asked and the reported
model apart. If you asked for a model, H7 sets
`CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK=1` on added accounts, so that
Claude reports a refusal instead of quietly answering with another model
[docs].

## 5. Fixes to the swap that come first

All are in today's swap and also affect Claude to Codex.

1. **Forks.** A fork's log holds only a pointer to its parent; the handoff
   reads only the fork's own log [code]. Moving a started fork therefore
   loses everything said before the fork, while the notice promises the
   whole conversation. The handoff must read the parent's log up to
   `from_seq` first, and so on for forks of forks. If a parent cannot be
   read, the move is refused.
   An unstarted fork is refused today. With this fix it may move: H7 drops
   the fork pointer and hands over the parent's text.
2. **Queued messages.** `awaiting` is one flag, and any ended turn clears it
   [code]. With two messages sent, a move right after the first turn stops
   the CLI before it answers the second. The thread must count messages
   without an answer. Because the CLI can fold two messages into one turn
   [assumed], a left-over count ends after two seconds in which no turn
   starts.
3. **What an account is known to have.** `Earlier` stores the log's head at
   the moment of the move [code]. A message that was logged but never
   reached the CLI then counts as known. Store instead the point just before
   the first message without a completed turn. A repeated message costs less
   than a lost one.
4. **After a crash.** `turn_open` stays true in the log when the server is
   killed during a turn. Then a move is refused with "a turn is running",
   and "stop it" does nothing [code]. When a thread starts and finds an open
   turn but no process, it writes a `turn_ended` with status interrupted.
5. **Dead subagents.** Nothing closes a mirrored subagent when its CLI ends
   [code], so "a subagent is still working" can block moves forever. Close
   them as interrupted when the process ends, and at start. A thread also
   asks its open child threads once at start; one without a process answers
   "stopped". The refusal names the subagent.
6. **Stopping the old process.** `Engine::stop` has no way to say "it did not
   end"; `cool` reports only that the log could not be written, and it has
   dropped the handle by then, so a second try passes [code]. `stop` must
   answer ended, killed or not confirmed, within a time limit. The actor
   keeps "not confirmed" or "log not written" and refuses moves and starts
   until it is resolved. A restart of H7 also resolves it.
7. **A fresh start on the same backend.** `swapped.fresh` must be folded in
   this order: save the leaving session only if `from` differs from
   `backend`; drop the target's entry; clear `session_id`; set `pending` if
   anything was said. Otherwise the existing fold brings the broken session
   back.
8. **Merging `threads/client-calls`.** That branch logs a person's message
   before it is sent [code]. The handoff must be read before that write, or
   the new message reaches the CLI twice.
9. **Old snapshots.** New fields built from the log are empty in an old
   snapshot, because only later entries are replayed [code]. Every PR that
   adds such a field raises the snapshot version, which forces a full replay.

## 6. Schema, events and permissions

### 6.1 New service `svc/accounts`

| Call | Tool | Arguments | Returns |
|---|---|---|---|
| `list` | `accounts:read` | `backend?` | `accounts: [{id, backend, name, state, billing, is_default, removed}]` |
| `check` | `accounts:use` | `backend?` | the same, after asking the providers' programs |
| `set_default` | `accounts:use` | `account` | nothing |
| `agree` | `accounts:use` | `from`, `to`, `on: bool` | nothing |

- `state`: `login_saved`, `signed_out`, `not_ready`, `missing` (no folder, no
  marker, or another home) or `unknown`.
- "Login saved" is all a status command can say. A login revoked on the
  provider's website still looks saved. Codex's command only loads the stored
  login, and it exits with 1 also when it cannot read it; only the text
  `Not logged in` means signed out [docs].
- `billing`: `plan`, `per_token` or `unknown`. H7 takes it from Claude's
  `authMethod` field and Codex's status line [docs]. It reads nothing else
  from that output and keeps none of it.
- `check` runs one status command per account at a time, shares the result
  and keeps it for a minute. `list` returns the last known state, so a plugin
  cannot make H7 start programs.
- Main is listed with the base id and the name "Main". The folder is never
  returned.
- Event `changed` (replicated, no fields) tells clients to read the list
  again.
- There is no network call to add, rename, remove or log in. A plugin or a
  paired phone cannot point H7 at a folder. An agent with a shell can
  (section 2).

### 6.2 New call `thread.use_account`

```toml
[calls.use_account]
args = { account = "string", model = "string?", accepted = "list<string>", fresh = "bool" }
returns = { moved = "bool", needs_ok = "list<string>" }
requires = { tool = "accounts:use" }
errors = ["h7/thread_cannot_swap", "h7/account_unknown", "h7/account_missing", "h7/account_not_ready", "h7/account_signed_out", "h7/account_main_changed"]
```

(Field numbers are left out here.)

- `account` is an account id, or a base id such as `claude`, which means Main.
- A non-empty `needs_ok` means nothing changed. It lists the accounts whose
  text would move, and any key found in a settings file. The client asks,
  then calls again with that list in `accepted`. If the list has grown, the
  call asks again.
- `fresh` starts a new session on the named account with the whole
  conversation. It is also allowed for the account the thread is on.

`thread.set_model` is in the schema but not served on
`threads/client-calls` [code]. It must be served before accounts ship, or
there is no way out of a refused model.

### 6.3 `thread.swap_backend` stays, with stricter rules

It needs only `thread:control`, which plugins and phones can have. It must
not become a way around `accounts:use`:

1. It takes base ids only. `claude` means the Claude account this thread was
   on last.
2. If the thread was never on that provider: Main, when the provider has no
   added accounts. Otherwise it is refused with `h7/account_needs_ok`,
   because choosing one is your act. It never uses the default for new
   threads.
3. If the last account was removed or is missing, it is refused. It never
   falls back.
4. If agreement is missing (section 7.3), it is refused.

With no added account, it works as today.

### 6.4 Starting threads

- `threads.create` takes base ids only. The server puts in the default
  account and writes the full id to `created`, so changing the default later
  never moves a thread. To start on another account, create the thread and
  call `use_account` before the first message.
- **Child threads.** Starting one refuses ids with a `.`. The same provider
  means the parent's current account. Another provider means its default
  account, but its prompt carries the parent's text, so the rule of
  section 7.3 applies: without agreement the start is refused with
  `h7/account_needs_ok`.

### 6.5 Events and stored state

- `created.backend`, `swapped.from`, `swapped.backend`, `handed_over.backend`
  may now hold an account id. No format change.
- `swapped.fresh` (`bool?`): new.
- `created.seen` (`list<string>`): new, for forks: the accounts whose text the
  parent holds.
- `thread.limits.paid_extra` (`bool?`): new (section 10).
- `Swaps` in the snapshot gains, built from the log:
  - `last`: per provider, the account the thread was on last.
  - `seen`: every account a message was sent to, also one whose turn failed.
- `asked_model` beside `model`.

### 6.6 Errors

| Code | Message | Next step shown |
|---|---|---|
| `h7/account_unknown` | There is no Claude Code account called "wrok". You have: main, work. | /account shows them |
| `h7/account_missing` | Work's folder is missing: `<path>`. Nothing was sent, and no other account was used. | Put it back, or run h7 account folder work `<new path>` |
| `h7/account_missing` (no answer) | Work's folder does not answer: `<path>`. Nothing was sent. | Check the disk, then try again |
| `h7/account_missing` (removed) | This thread is on Work, which was removed. Nothing was sent. | Type /account claude main to carry on |
| `h7/account_not_ready` | The login of Work is not finished. Nothing was sent. | On the computer H7 runs on: h7 account login work |
| `h7/account_signed_out` | Work is signed out. Nothing was sent. | On the computer H7 runs on: h7 account login work |
| `h7/account_main_changed` | H7 was started with another Claude Code login folder than before. Nothing was sent to Main. | Restart H7 from your usual shell, or accept it: h7 account main claude |
| `h7/account_needs_ok` | This would send the conversation to Work, and you have not agreed to that. | Type /account claude work |
| `h7/account_not_writable` | H7 cannot write in Work's folder: `<reason>`. | Free some space or fix its permissions |
| `h7/accounts_unreadable` | H7 cannot read accounts.toml: line 12. Threads on Main go on. | Fix the file, then try again |

- A suggested command names the provider whenever it differs from the
  thread's current one.
- In a child thread, which cannot move, the next step is:
  `Start this agent again from its parent thread.`
- Folder paths appear in local terminal output and in errors to a client that
  holds `accounts:use`. Others get the message without the path.

### 6.7 Permissions

- `accounts:use` goes into `NAMED_ONLY_TOOLS`, so `*` does not include it. A
  paired device gets it only through
  `h7-server pair <name> <key> --tools '*,accounts:use'`.
- It goes into `NEVER_GRANTED` for plugins.
- **Thread grants drop it.** `threads.create` hands the creator's limits to
  the thread [code]; without this step an agent in a thread your window made
  could hold it.
- **Existing windows.** A window pairs only when its key is unknown and never
  compares the tools [code]. After an upgrade every window would be refused.
  The local window must pair again when a tool is missing. The server reads
  `clients.toml` once at start [code], so the window then says:
  `Restart H7 to use accounts: h7 stop, then open H7 again.`
- **Changes are visible.** Every window shows a notice when an account, the
  default or an agreement changes, whoever changed it. A kept rule never
  covers a shell command that starts with `h7 account` or `h7-server pair`.
  This is a warning, not a wall: an agent can write the file directly.

## 7. Flows and exact texts

### 7.1 Add an account

On the machine that runs the server (over ssh if it is remote):

```
$ h7 account add claude Work
H7 will save the name "Work" and a folder for it:
  /Users/me/.h7/accounts/claude.k7fm2q9x
Claude Code does the login itself. H7 does not see your password or token.
Use only accounts that are yours.

This account starts without your usual settings, skills, MCP servers, allow
rules and project notes. Claude Code deletes its chats after 30 days unless
you set cleanupPeriodDays in that folder's settings.
Use your usual CLAUDE.md there too? [Y/n]

Your browser may be signed in to another account. Check the name before you
approve.

  (Claude Code's own login runs here)

Claude Code says:
  (the output of its own status command)

Is this the account you want as Work? [y/N] y
Work is ready. In a thread, type /account work
```

1. H7 checks the name, creates the folder (0700 on Unix, the user profile's
   permissions on Windows), writes the marker and checks that it can write
   there.
2. For Claude and a "yes", it writes a `CLAUDE.md` holding only
   `@~/.claude/CLAUDE.md`, the documented way [research]. It copies nothing
   else: a settings file can hold keys or hooks.
3. It saves the entry with `ready = false`, then runs the unmodified provider
   program with the terminal passed straight through. A lock allows one login
   at a time, because Codex uses a fixed port [research].
4. It runs the status command. "Ready" depends on that and on your "yes",
   never on the login's exit code: Claude can print "Login successful." with
   nothing saved when the disk is full [docs].
5. If a server runs, H7 asks it to check too, because it can see another
   login than your terminal does (section 12):
   `This terminal has the login, but the H7 server cannot read it.`
6. It checks Main before and after, and says so if Main got signed out.

Variants:

- `--print` shows the commands and runs nothing.
- `--folder <absolute path>` uses an existing folder. It is refused if it is
  relative, missing, a link, a network path, inside a workspace, the
  provider's default folder, Main's recorded folder or already registered.
  H7 compares the files' identity on disk, not the spelling, and refuses a
  folder that has another account's marker.
- Words after `--` go to the provider's login:
  `h7 account add codex Work -- --device-auth`.

Other endings:

- Cancelled or failed: `Work is saved but not signed in. Try again: h7 account login work`
- You answer no: `Work is not ready. Sign in again: h7 account login work`
- No accounts for this backend: `This agent has one login here. H7 cannot add another.`
- `/account add work` inside H7: `Accounts are added on the computer H7 runs on. Run there: h7 account add claude work`

### 7.2 See the accounts

```
/account
  Claude Code
  > Main       login saved
    Work       login saved    new threads
    Lab        login saved    billed per token
    Uni        signed out     h7 account login uni

  /account <name> moves this thread. >  marks where it is now.
```

- It lists the provider of the thread you are in. `/account all` lists every
  provider.
- It shows no remaining limits of other accounts. That would make it a tool
  for picking an account by what is left.
- No added account: `Claude Code has one login here. Add another on the computer H7 runs on: h7 account add claude <name>`

The status line shows the account beside its limits, only when that provider
has more than one: `Work · 5h 42% · week 18%`.

### 7.3 Move a thread

**The first time text would go from one account to another**, H7 asks. The
answer is saved for that direction and used in all your threads:

```
/account work
  Move this thread to Claude Code (Work)?
  Your next message also sends this conversation, including commands and
  file contents, from Main to Work. If Work belongs to an organisation,
  its admins may be able to read it. Work may keep notes from it for this
  project. The first answer uses more of the limit, or paid extra usage if
  that is on.
  Type /account work yes to move it.
```

- For an account billed per token, the last sentence is:
  `Work is billed per token.`
- If H7 already knows that the named account is at its limit, it adds:
  `Work has reached its limit until 15:00.` It names no other account.
- The picker shows the same text with `[Move]` and `[Stay on Main]`.

**The rule.** H7 asks when both are true: the next message will hand text
over, and for some account in `seen` you have not agreed to the direction
from it to the target. The target itself never counts. So text from Work
cannot reach Uni by way of Main unasked, and going back before anything was
said asks nothing. Moves in which only main logins are involved keep today's
behaviour: a notice and no question.

`/account agree <name>` records the direction from the current account
without moving the thread, for a child thread that was refused.

**After the move** (the notice in the thread):

- First time: `This thread is on Claude Code (Work) now. Your next message also sends the conversation so far to that account.`
- Coming back: `This thread is on Claude Code (Main) now. It goes on in its earlier chat, and your next message also sends what it missed since then to that account.`
- Coming back, nothing missed: `This thread is on Claude Code (Main) now. It goes on in its earlier chat and missed nothing since.`
- Nothing said yet: `This thread is on Claude Code (Work) now.`

Added when they apply:

- `Approvals given only for this thread were cleared. Your folder and global rules still apply.`
- `It asks before each action again.`
- `Left out: 2 images, 3 older turns.`
- `2 agents of this thread stay on Main.`

Nothing is sent until your next message, so `/account main` takes the
conversation back. It does not bring back the cleared approvals or the mode.

**When it cannot move**, nothing changes:

- `A turn is running; wait for it, or stop it.`
- `A message is still waiting for its answer.`
- `An approval or question is open; answer it first.`
- `The subagent "review tests" is still working.`
- `Only a top-level thread can move. Start this agent again from its parent thread.`
- `The thread this one was forked from cannot be read, so its conversation cannot move.`
- `The old Claude Code process has not ended yet. Try again, or restart H7.`
- `The end of this conversation could not be saved: <reason>.`
- `This thread is on Work already.`
- `Work is a Codex account and this thread is on Claude Code. /account codex work moves it there.`
- `This device may not change accounts. The owner can pair it again with --tools '*,accounts:use'.`

**Order inside the server:**

1. Refuse if the thread is busy.
2. Look the account up. Check its folder (2 s) and its sign-in (5 s). A clear
   "signed out" refuses; a timeout or an unclear answer does not. For Main,
   "signed out" only warns: Main can be paid in ways H7 does not see, and
   someone leaving a removed account needs a way out.
3. Check agreement and settings files.
4. Stop the old process. Without a confirmed end, refuse.
5. Check busy and folder again.
6. Write one `swapped` entry, then the notice.

The new process starts with the next message. One thread holds one running
session [code], so two accounts never work in it at once. A stopped process
also cannot wake up when its limit resets.

### 7.4 New threads

`/account default work` answers: `New Claude Code threads start on Work. Open threads stay where they are.`
The same with `h7 account default claude work`.

### 7.5 A chat that no longer opens

A settled thread whose session is gone fails on every message with no way out
[research]; Codex opens a new, empty chat with only a warning [code]. New
behaviour, also for people with one login:

`Claude Code could not reopen this chat. Type /account fresh to go on in a new chat with the conversation from H7's own log.`

`/account fresh` answers: `This thread starts a new chat on Claude Code (Work). Your next message also sends the conversation so far.`

A likely cause on an added account is Claude's cleanup after 30 days. H7 does
not start afresh by itself, because a broken CLI can look like a lost session
and the full handoff costs usage.

### 7.6 Log in again, rename, move, remove

```
$ h7 account login work
  (Claude Code's own login and status output)
Is this the same account as before? [y/N]
```

H7 sets `ready = false` before the login starts and back only after your
"yes". Meanwhile nothing starts on that account. On "no" it stays not ready:

`Then Work must not go on: its chats and what you agreed to belong to the other account. Sign in with that one, or add this one under a new name.`

`h7 account login claude main` and `h7 account status claude main` do the
same for Main's recorded folder, without `ready`.

```
$ h7 account rename work Office
Work is called Office now.

$ h7 account folder work /Volumes/big/h7/accounts/claude.k7fm2q9x
```

`folder` accepts only a folder with this account's marker, keeps the id and
always asks for a new login. A copied login file must not be used in two
places: the first renewal on one side ends the other [research].

```
$ h7 account remove work
2 threads are on Work. They keep their history. /account main moves them.
1 agent of another thread is on Work. Start it again from its parent.
A turn is running on Work. Stop it? [y/N]
Also sign out of Work on this computer? [y/N]
Work is removed. Its folder still holds its chats:
  /Users/me/.h7/accounts/claude.k7fm2q9x
Delete it yourself if you do not want them.
```

- H7 never deletes a login folder. Removing an account drops its agreements.
- Main: `Main is your usual login. H7 cannot remove it.`
- **Running processes.** When an account is removed, not ready, or its
  `login` count changed, the server stops its idle and pooled processes at
  once. A running process would otherwise keep the old login.
- `h7 account agreed` lists the saved agreements;
  `h7 account agreed --forget main work` withdraws one.

### 7.7 At a limit

`Work has reached its limit. It resets at 15:00.`

If the provider goes on with paid credits:

`Work has used up its plan limit. It goes on with paid extra usage.`

Nothing else. No other account is suggested, and the 0.5 "limit reached,
change backend?" offer must leave out accounts of the same provider when it
is ported.

### 7.8 Forks, subagents, helper calls

- **Fork:** takes the thread's current account and inherits `seen`. It stays
  refused once a thread changed backend or account *after* something was
  said. Today any swap blocks it [code]; a choice made before the first
  message no longer will.
- **Subagents inside the CLI** run in its process, so on its account.
- **Child threads** cannot move and stay on their account when the parent
  moves. The move notice counts them.
- **Helper calls** do not say which thread they are for [code], so H7 cannot
  tell that a text comes from Work. `backends.complete` gets an optional
  `thread`. With it, the call runs on that thread's account. Once a provider
  has an added account, a call without it is refused with
  `h7/backends_no_helper`. This ships before `use_account`.

## 8. Failure behaviour

**One rule: H7 starts the provider's program only in the folder of the
account the thread is on. If that folder or login cannot be used, H7 says so
and sends nothing. It never falls back to another account.**

- **The folder and its marker are checked before every message**, also when a
  process is already running. `heat` returns early then [code], so the check
  comes before that. If the account is gone, the process is stopped.
- The check runs outside the actor's thread with a limit of 2 seconds, one at
  a time per account, so a dead network disk cannot block a thread.
- H7 never recreates a missing folder.
- H7 writes a test file at `add`, `login`, `folder` and before a move, not
  before every message. After a failed start or turn it does so again, to
  name a full or read-only disk as the cause.
- The thread starts its process before it logs or sends a message [code]. A
  refused start leaves nothing in the log. Clients must keep the typed text.
- **A login that ends during a turn** ends the turn as failed. The move stays
  pending. The driver recognises the provider's own error
  (`authentication_failed` in Claude [docs]) and always adds the sign-in
  command, whatever the status command says.
- `h7 account status work` prints the provider's own answer.

## 9. Edge cases

| # | Case | Expected result |
|---|---|---|
| 1 | Main to Work to Main | Main resumes its own session and gets only what it missed |
| 2 | Main to Work to Main, nothing said | Same session, nothing sent, nothing asked; approvals and mode stay reset |
| 3 | Two moves before the next message | Only the last target gets the conversation, once; the one in between is no source |
| 4 | Work's first turn fails, back to Main | Main resumes; Work's session is dropped, but Work is in `seen` |
| 5 | Same, then Work again | Work gets everything, in a new session |
| 6 | Move during a turn, approval, question or subagent | Refused with the reason; nothing changed |
| 7 | One or several messages wait for a turn | Counts as busy until all are answered |
| 8 | A turn starts by itself while the old process stops | Refused; the thread stays where it was |
| 9 | The old process does not end, also on a second try | Refused; no `swapped` entry, no new process |
| 10 | The log cannot be written while it stops, also on a second try | Refused with that reason |
| 11 | Claude waits by itself for a limit to reset | Counts as a running turn; stop it first |
| 12 | Server killed before the `swapped` entry | On Main after restart |
| 13 | Server killed after the entry, before the snapshot | On Work, pending; the old warm state is not used |
| 14 | Server killed during a turn or with a subagent open | After restart the turn and subagent are closed as interrupted; the move works, also when the account is gone |
| 15 | A message was logged but never reached Main's CLI; move away and back | Main gets that message |
| 16 | Folder deleted while the thread is idle | `account_missing`; no process starts; folder not recreated |
| 17 | Folder deleted while a process runs | The next message is refused; the process is stopped |
| 18 | Disk not mounted, empty mount point present | `account_missing`: no marker |
| 19 | Folder back after several refused messages | Work resumes its **earlier** session |
| 20 | Organisation, login or folder error after the process started, twice | Same: the earlier session is kept |
| 21 | Folder on a disk that does not answer | Refused after 2 s; the thread still takes other calls |
| 22 | Folder full or read-only | `account_not_writable` |
| 23 | Account removed while threads are on it | They stay readable; messages refused; `/account main` works, also if Main looks signed out |
| 24 | Same, in a child thread | Refused with its own text |
| 25 | Same, in an unstarted fork | It can move; the parent's text is handed over |
| 26 | "Work" removed, a new "Work" added | New id; old threads do not move to it |
| 27 | Renamed while a thread is open | The new name shows; login and session unchanged |
| 28 | `Work` and `work` | The second is refused |
| 29 | One name under two providers | Allowed. `/account work` means the thread's provider; `/account codex work` names the other |
| 30 | `accounts.toml` damaged or from a newer version | Threads on Main go on. Accounts, and new threads of a provider whose default cannot be read, are refused; never overwritten |
| 31 | Two `h7 account` commands at once | The second waits for the lock; both entries kept |
| 32 | Disk full while saving | The old file stays whole; the command says so |
| 33 | Login cancelled, or the window closed | Listed as not ready; `login` continues |
| 34 | Wrong person approved in the browser | You answer no; the account stays not ready |
| 35 | Server's shell has `ANTHROPIC_API_KEY`, custom headers or a cloud switch | Work gets none of them. Main keeps them |
| 36 | The shell running `h7 account add` has them | Login and status do not get them; "ready" describes the folder |
| 37 | Server started from a shell with another login folder, or from a thread on Work | Main refused with `account_main_changed` |
| 38 | Project settings hold a key | Asked before the first message there |
| 39 | Warm state from before a move | Dropped |
| 40 | Pool switched on later | Accounts are prestarted under their own id; never shared |
| 41 | `swap_backend("claude")` on a thread on Work | `swapped = false` |
| 42 | Work to Codex to `swap_backend("claude")` | Back on Work, not Main |
| 43 | Same, but Work was removed | Refused; the text says `/account claude main` |
| 44 | `swap_backend` with an account id | Refused |
| 45 | `swap_backend("claude")`, thread never on Claude, two Claude accounts | Refused with `account_needs_ok`, whatever was agreed before |
| 46 | A plugin or agent calls `use_account` | Refused by the Warden |
| 47 | An agent starts a child on another provider without agreement | Refused with `account_needs_ok` |
| 48 | Agreed Main to Work and Work to Uni; thread went Main, Work, then Uni | Asks about Main to Uni |
| 49 | Two windows move the thread at once | One wins; the other gets "already" or is judged against the new account |
| 50 | Window reconnects during a move | It shows the account from the log; no old limits |
| 51 | You never chose a model | Work uses its own default |
| 52 | The model you chose is not on Work's plan | The provider's error is shown; the move stays pending; set another model |
| 53 | `bypassPermissions` or `auto` before a move | Becomes `default`; the notice says so |
| 54 | Only a slash command is sent after a move | It goes alone; the next ordinary message brings the conversation |
| 55 | Very long thread, or images | Cut to the limit; the text marks each spot; the notice counts them |
| 56 | Fork, one message, then a move or `fresh` | The text from before the fork is included |
| 57 | Fork's parent cannot be read | Refused with the reason |
| 58 | Account chosen before the first message, then fork | Allowed; the fork is on that account |
| 59 | `fresh` on the account the thread is on | A new session; the broken one does not come back |
| 60 | Codex cannot resume on a settled thread | Refused with the `/account fresh` text; no empty chat |
| 61 | Snapshot from a build without `seen` | Full replay; the question names every source |
| 62 | Older server with the swap opens a thread on Work | "Unknown backend"; nothing goes to Main |
| 63 | `H7_HOME` moved or copied | Added accounts are missing until `h7 account folder`; the original is never touched |
| 64 | One folder registered twice under two spellings | Refused by file identity and marker |
| 65 | Path with spaces or non-ASCII characters | Works on all three systems |
| 66 | A login revoked on the website | Looks saved; the first turn fails with the sign-in command |
| 67 | Account removed or signed in again while a process is idle | The process is stopped |
| 68 | Many threads on one account | Allowed. Turns exclude each other only within a thread |
| 69 | Window paired before the upgrade | Pairs again and asks for a restart |
| 70 | `h7 bug`, also with `accounts.toml` damaged | No account names, ids or paths |

## 10. Limits, usage, models and history

Version 1:

- **Limits belong to an account, not a thread.** Today each thread shows its
  own last report, and `limited` stays after the reset time [code]. The
  server keeps the last report per account id and gives it to every thread
  there. `limited` ends when the reset passes. A move clears the old numbers.
- **Paid extra usage is shown.** Both drivers drop this fact today: an account
  that goes on with credits counts as not limited [code]. `paid_extra`
  carries it, and the status line says `Work · paid extra usage`. In `-p`,
  Claude can bill some models to credits without asking [docs].
- `PlanLimits` on `core06-plugin-usage` learns a thread's backend only from
  `created` [code]. It must follow `swapped`.
- **Money totals.** Claude reports the whole session's cost so far, also
  after a resume [docs], and H7 adds that figure for every turn [code]. The
  total is already too high with one login. Count only the increase per
  session, as 0.5 did, and store the account id in each row.
- Accounts use the model list of their provider's main login.

Known gaps, to document:

- Another plan may lack a listed model.
- History import and `history.usage` read only Main's Claude folder. H7's own
  threads are complete.
- Claude deletes an account's chats after 30 days by default [docs].
- Claude's automatic project notes live in each account's folder [docs]. A new
  account starts without them, and an account that received a handed-over
  conversation may keep notes from it for later threads in that project.
- Images of earlier messages are not handed over. H7 has them stored, so a
  later version can attach them.

## 11. File protection

Two lists protect folders by name [code]: the files service's `PROTECTED`
(never written) and `approval/rules.rs` `PROTECTED` (always asked). `.h7` is
on both.

- Add the real `H7_HOME` and every registered folder to both **by path**, for
  an `H7_HOME` with another name or a `--folder` account.
- Add `.codex` to the approval list, where it is missing [code].
- **New rule:** refuse *reads* of the files named in `login_files`, in every
  registered and default folder. No such rule exists today [code]. Only those
  files: the CLI keeps its own plans and notes in the same folder.
- None of this covers shell commands.

**Paths can still reach the log.** H7 writes none, but the CLI's own tool
calls can name files in its folder, and its last error line goes to
`server.log` [code]. The folder name says nothing about the account. H7 takes
registered paths out of error notices and handoffs. The bug report removes
everything below `<home>/accounts`, and all registered folders, ids and
names; if it cannot read `accounts.toml`, it leaves the log section out.

## 12. Systems

| | What matters |
|---|---|
| macOS | Claude's login is in the Keychain, tied to the folder. If the Keychain is locked, as over ssh, Claude writes `.credentials.json` into the folder instead [docs]. A terminal and a server can then see different logins, so H7 asks both. The signed-out text mentions a locked Keychain. H7 never opens it |
| Linux | The login is a 0600 file in the folder. In a container, `H7_HOME` must be a volume |
| Windows | No `\\?\` form in stored paths; no network shares or `\\.\` paths; `.cmd` shims start through the existing launcher; variable names ignore case |

Claude's separate Keychain entries are reported fixed in 2.1.326 [research].
H7's minimum is 2.1.346 [code], so no change is needed.

Leave `accounts/` out of backups: a restored login is a copy.

## 13. Test plan

Rules from `docs/contributing/testing.md`: fakes only, a temporary `H7_HOME`,
one behaviour per test, tables for repeated cases, each contract tested in the
crate that owns it. The gate is GitHub `ci` on Linux and Windows.

**Swap fixes (`server/threads/tests/swap.rs`, before accounts)**
- Forks: move and `fresh` after one message, unstarted, fork of a fork, parent
  gone.
- Two sends, first turn ends, move at once. A send that fails after it was
  logged, then away and back.
- Kill during a turn and with an open subagent, restart, then move.
- A process that does not end, and a log that cannot be written; each with a
  second try.
- `fresh` on the current backend.
- Through the `thread.send` call: the new message occurs once.
- A snapshot from the build before gives the same `seen` as a full replay.

**Accounts file (new crate)**
- Table of names, paths, ids, markers and homes; cases 26 to 34 and 63 to 65.
- The agreement rule, with cases 2, 3 and 48.

**Backend contract:** the `[accounts]` table parses; a bad one is refused.

**Host (`server/threads/tests/host.rs`)**
- One table over new, resumed, warm, forked, prestarted and helper starts and
  the login and status commands. An added account gets its folder and none of
  the cleared variables; a made-up `ANTHROPIC_NEW_THING` is cleared too.
  Main's environment is untouched.
- The stored start holds no folder. No marker, no process.
- A server started with a registered folder in its environment never runs Main
  there.

**Accounts in the swap**
- Extend the random-steps property test: two providers with two accounts
  each. Steps: message, queued message, move, failed turn, missing folder,
  fork, restart, kill and `fresh`. Always true:
  1. an account that settled knows the whole conversation;
  2. a session id is opened only in the folder that made it;
  3. at most one live process per thread;
  4. no message reaches an account the log does not name;
  5. no text reaches an account without agreement from each of its sources.
- Single tests for cases 8 to 25, 41 to 47 and 51 to 60.
- A CLI that starts, prints an organisation error and exits twice, then works.
- One rule of each scope across a move.

**Permissions:** one table of callers (local window, paired `*`, paired with
the tool, plugin, thread made by the local window, subagent) against
`use_account`, `set_default`, `agree`, `check`, `swap_backend` and starting a
child. An upgrade from a `clients.toml` with `*,logs:read`.

**Helper calls:** text of a thread on Work never starts a process with Main's
environment.

**Terminal command with a fake CLI:** success, cancel, failure, program
missing, status that hangs, status unclear, "login successful" with nothing
saved, "no" at the question. The fake records its arguments and environment.

**Privacy:** the fake login file holds a marker, the fake status prints an
email, and the fake CLI writes a plan file and an error that name its folder.
The marker and the email are nowhere. The bug report has no path, id or name.

**Usage:** A, B, A with running totals counts each amount once.

**Clients:** snapshots with one account, two accounts, a long name, a removed
account, a narrow window, the question and the picker. Limits clear on a
move. Typed text survives a refused send. Parity rows in both clients.

**Nightly:** the property test with more steps; kill the server at each step
of a move; two processes writing `accounts.toml`.

**Release layer:** the terminal command and one A, B, A trip with fake CLIs on
Linux, Windows and macOS.

## 14. Pull requests

All into `staging` or the current 0.6 base, each with green `ci`. **None are
pushed until the owner says so.**

**First, useful without accounts**

| # | Change |
|---|---|
| 1 | The swap itself (this branch), in the first 0.6 release |
| 2 | Forks hand over the parent's conversation (5.1) |
| 3 | Queued and lost messages (5.2, 5.3) |
| 4 | Turns and subagents left open by a crash (5.4, 5.5) |
| 5 | A confirmed stop (5.6) |
| 6 | Merge `threads/client-calls` with the swap (5.8) and serve `set_model`. Until then no client can swap |
| 7 | "Session not found" as its own error; `swapped.fresh` (5.7); Codex refuses instead of opening an empty chat |
| 8 | Asked and reported model apart; images counted in the handoff notice |
| 9 | Limits: clear on `swapped`, end at the reset, `paid_extra`, `PlanLimits` |
| 10 | Money totals count the increase per session |
| 11 | Port the 0.5 removal of nested Claude session variables |

**Accounts**

| # | Change | Needs |
|---|---|---|
| 12 | Accounts crate: file, lock, ids, marker, folder identity, agreement rule | |
| 13 | `[accounts]` table in the manifests | |
| 14 | `h7 account add, login, status, list, rename, default, folder, main, agreed, remove` | 12, 13 |
| 15 | `AccountFactory`, the resolver, Main's recorded folder, checks before every message, stopping processes on a change | 7, 12, 13 |
| 16 | Review of every reader of `backend` that expects a plain id (`model_label`, history, placement, clients) | 15 |
| 17 | File protection and login-file reads; bug report | 12 |
| 18 | `accounts` service, `accounts:use`, thread grants drop it, windows pair again | 12 |
| 19 | Helper calls name their thread | 15 |
| 20 | `use_account`, agreement, settings-file check, `swap_backend` rules, defaults, fork and child rules, texts | 1 to 8, 15, 18, 19 |
| 21 | Limits and usage per account | 9, 10, 15 |
| 22 | `/account` as text | 20 |
| 23 | TUI: name in the status line, picker, question | 22 |
| 24 | Desktop: the same | 20 |
| 25 | Guide page: setup, what a new folder lacks, terms, known gaps | 22 |

**Hand tests 1 to 7 come before PR 14.** They need no H7. If two logins do not
stay apart on a system, "account = folder" is wrong there and the rest must
wait.

**Later:** the read-only plugin panel, usage view per account, history of
other folders, models per account, images in the handoff, a default per
project folder.

## 15. Decisions and hand tests

### 15.1 Decisions for the owner

| # | Question | Recommendation |
|---|---|---|
| 1 | May a thread move to another account of the same provider while the first is at its limit? | Allow it by hand, with no offer and no rotation. This lowers the risk but does not make it allowed; the provider could restrict your accounts. If getting past limits is the main purpose, ask both providers in writing before building further. Stricter: refuse until the reset |
| 2 | Core feature or plugin? | Core. A read-only panel plugin can follow |
| 3 | Remove API-key and provider variables for added accounts? | Yes, all by prefix, and name them during setup. Anthropic says products may not disable a login method [research]; Main stays untouched, so this reads as following your choice, but that is a reading. Stricter: refuse to start and name the variable |
| 4 | What happens to "always allow" when the account changes? | Clear what was allowed for this thread. Keep folder and global rules shared, and say so. Stricter: bind those rules to an account, at the cost of many repeated questions |
| 5 | Ask before a conversation moves to another account? | Yes, once per direction for all threads, and `h7 account agreed` can withdraw it. Stricter: once per thread |
| 6 | Let H7 read who is signed in? | Not in version 1. It asks "Is this the same account?" after each login. It cannot notice a changed login in Main. A one-way fingerprint kept on this computer would, but H7 would have to read account details. Hand test 6 records what is available |
| 7 | Where do login folders live? | Under `~/.h7/accounts`, which is already protected. Deleting `~/.h7` then also deletes those chats and, except for Keychain entries, the logins, so uninstall must warn. `--folder` covers other wishes |
| 8 | May paired phones and other computers switch accounts? | Only when you name the tool while pairing |
| 9 | May `h7 account add` start the provider's login? | Yes: it is their unmodified program in your terminal. For more distance from "offering Claude.ai login", make `--print` the default |
| 10 | A project's settings hold an API key: ask or refuse? | Ask once per account and folder |

### 15.2 Hand tests with real accounts

Only the owner runs these, never an agent. Use two accounts of your own, **new
empty folders**, a throwaway project and a shell with no `ANTHROPIC_*`,
`CLAUDE_CODE_*`, `CODEX_*` or `OPENAI_*` set. Never copy login files. Write
down the CLI versions.

**Before PR 14**, no H7 needed:

1. **Logins stay apart.** Log in with
   `CLAUDE_CONFIG_DIR=$A claude auth login`, then the same with `$B`. Run
   `claude auth status` in each, reboot, repeat. Do the same with
   `CODEX_HOME` and `codex login status`. *Pass:* each shows its own account.
   Repeat on macOS, Linux and Windows.
2. **Logging out of B leaves A and your usual login.** *Pass:* both still
   answer a message. For Codex, test both `file` and `keyring` storage. If
   keyring fails, H7 must require `file`.
3. **Main means unset.** Compare `claude auth status` with the variable unset
   and set to `$HOME/.claude`. Only look; do not log in or out. *Learn:*
   whether they differ.
4. **What beats the folder.** With B logged in, set a dummy
   `ANTHROPIC_API_KEY` and send one message; then put a dummy `apiKeyHelper`
   in the project's settings instead. For Codex, set an invalid
   `CODEX_ACCESS_TOKEN`. *Learn:* which of them is used.
5. **Console logins and profiles.** This one can sign out your usual login.
   Run it as a separate OS user or on a spare machine. There, log in to a
   claude.ai account with the default folder. Then sign in with
   `claude auth login --console` and no API key, with
   `CLAUDE_CONFIG_DIR=$B` and `ANTHROPIC_CONFIG_DIR=$B/anthropic`. *Pass:*
   the first login still works, a second Console account in `$C` stays
   apart, and after logging `$B` out it does not answer through another
   profile. *If it fails:* `--console` stays refused.
6. **Signed-out answers.** Log out of B. Record the status command's exit code
   and text and the exact error of a message, for both CLIs. Repeat after
   revoking the login on the provider's website. Note whether the status
   command changes the login file, and which account fields Claude's
   `initialize` and Codex's `account/read` return. With personal data
   removed, these become test recordings.
7. **First run without a terminal.** Log in to a new folder, never open it
   interactively, then send one message with `-p` in an untrusted project.
   *Pass:* it answers and does not wait for a setup or trust question.

**With the finished feature:**

8. **A, B, A.** Tell Main a code word, move to Work, ask for it and add a
   second word, move back, ask for both. *Pass:* both known, and each turn
   appears on the right provider usage page.
9. **Overnight.** Keep a thread open on each account for more than 12 hours,
   with a message now and then. For Codex, repeat after more than 8 days.
   *Pass:* no new login.
10. **Moving often (Codex).** Move away right after an answer, about 20 times.
    *Pass:* no login prompt. Stopping Codex during a token refresh is reported
    to break the login [research].
11. **Two messages at once.** Send two quickly and move the moment the first
    answer ends. *Pass:* the move is refused, or the second message is
    answered. *Learn:* when Claude folds two messages into one turn.
12. **A real limit.** When an account reaches its limit in normal use, check
    the notice, and that nothing moves by itself. If you accept decision 1,
    move by hand: the old limit must disappear, and the first account must
    not continue by itself after its reset. If paid extra usage is on, check
    that H7 says so.
13. **Cost of a move.** In a long thread, note usage before and after a move.
    *Learn:* whether the warning is strong enough.
14. **Notes.** Move a thread from Work to Main and let Main answer. Look in
    Main's notes for that project. *Learn:* whether Work's text was kept.
15. **Terminal and server (macOS).** Run `h7 account add` over ssh with the
    server started from the desktop, then the other way round. *Pass:* H7
    says so when the two see different logins.

## 16. Not verified

- Nothing was built or run. The code points come from reading this checkout.
- Terms of use come from the earlier research. This is not legal advice.
- That `ANTHROPIC_CONFIG_DIR` keeps Claude's Console logins apart. The docs
  only say that it moves the profile folder. Until hand test 5, no other rule
  here depends on it.
- That `CLAUDE_SECURESTORAGE_CONFIG_DIR` and
  `CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG` exist. They are not on the public list
  of variables. Clearing them does no harm.
- Which `CODEX_*` and `OPENAI_*` variables must be kept.
- How each CLI words "session not found".
- When a CLI folds two queued messages into one turn, and whether two seconds
  are enough to tell.
- That an id with a `.` passes through every part of 0.6: search, trace and
  desktop were not checked. PR 16 covers this.
- That the Warden refuses `use_account` without the tool once
  `threads/client-calls` is merged. The thread itself does not call
  `admit_call` today [research].
- That both clients keep the typed text after a refused send.
- That the server can limit a new folder to its owner on Windows when
  `H7_HOME` is outside the user profile.

## 17. Pages read

- Claude Code: [authentication](https://code.claude.com/docs/en/authentication),
  [variables](https://code.claude.com/docs/en/env-vars),
  [settings](https://code.claude.com/docs/en/settings-reference),
  [commands](https://code.claude.com/docs/en/cli-reference),
  [models](https://code.claude.com/docs/en/model-config),
  [memory](https://code.claude.com/docs/en/memory),
  [errors](https://code.claude.com/docs/en/errors),
  [login problems](https://code.claude.com/docs/en/troubleshoot-install),
  [cost](https://code.claude.com/docs/en/agent-sdk/cost-tracking)
- Codex: [`cli/src/login.rs`](https://github.com/openai/codex/blob/main/codex-rs/cli/src/login.rs),
  [`login/src/auth/storage.rs`](https://github.com/openai/codex/blob/main/codex-rs/login/src/auth/storage.rs)
