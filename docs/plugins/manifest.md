# Plugin manifest (`plugin.toml`)

Every plugin folder has a `plugin.toml`. H7 reads it before any of the
plugin's code runs. Schema 2 declares everything about a plugin; schema 1,
the older form, is still read.

Check a plugin before you publish or install it:

```commands
h7 plugin check [--fix] [folder...]  every problem, with file, line and column (default: the current folder)
```

It reads the manifest, the folder's name and a lazy plugin's `init.luau`,
and never runs the plugin's code. It prints `ok <folder>` for a clean one
and exits 1 if any folder has an error.

For a schema-3 plugin it also checks the fixed layout, the H7 lints,
strict mode (every `src/*.luau` and `tests/*.spec.luau` starts with
`--!strict`, none turns it off, and a `.luaurc` sets no other
`languageMode`) and the docs (the README names every command, action and
setting; the CHANGELOG has a heading for the version), then runs the Luau tools from
`<home>/tools`: types (`luau-lsp analyze` with H7's type bundle), style
(StyLua) and lint (selene). A tool that is not installed is skipped with
a warning. `--fix` formats the code with StyLua first.

Schemas 3 and 4 keep five top-level keys for features this H7 does not
have: `[triggers]`, `[shell_hooks]`, `[mcp_servers]`, `[import]` and
`[bridge]`. A manifest that uses one fails the check and install with
`h7/manifest_reserved`, so no plugin ships a key that does nothing.

In schema 3 a `[commands.<name>]` table may also say how the command is
typed and whether it runs only in a thread. The catalog lists both:

```toml
[commands.wt]
description = "Work in a new worktree"
usage = "/wt new <name>"   # starts with /<name>; words after it are arguments
needs_thread = true
```

A command may also give a heading for the `/` menu, other names, and its
arguments. A client completes each argument as it is typed. `usage` is
made from the arguments when the table gives none (`/review <target>
[into]`). A hidden command is left out of the menu but still runs when
typed:

```toml
[commands.review]
description = "Review a branch"
category = "git"
aliases = ["rv"]           # other names; one that another command holds is dropped
hidden = false

[commands.review.args.target]
kind = "choice"            # text, choice, thread, path, model or option
required = true            # a required argument comes before any optional one
complete = true            # a choice the plugin completes with Input:Complete
doc = "A branch or commit"

[commands.review.args.into]
kind = "thread"            # thread, path, model and option complete in the client
```

The plugin completes a choice argument with
`Input:Complete("review", function(arg, partial, thread) ... end)`, which
returns at most 200 `{ Id, Label, Detail? }` choices. An alias another
command's name or an earlier alias already holds is dropped and listed in
the catalog's conflicts, as two plugins' commands with one name are.

In schema 4 (plugin API 3) a `[hooks.<point>]` table declares a hook
point the plugin uses, by its schema key. The declaration grants the
point's scope (`tool_check` grants `hooks:check`), which H7 asks for at
install, and loads the plugin at start. `hooks` is never listed under
`[services]`.

```toml
[hooks.tool_check]
why = "Stops git push while the tests fail."   # shown at install
priority = 0   # -100 to 100, higher runs first; 0 by default
fail = "deny"  # what a fault counts as: one of the point's fail choices
```

The code registers one handler per point as it loads:
`h7:GetService("Hooks"):On("tool.check", fn)`. The check refuses an
unknown point, a `fail` the point does not take, a `Hooks:On` with no
declaration and a declaration with no `Hooks:On`. The points are listed in
[`api/hooks.md`](api/hooks.md) and [`api/thread.md`](api/thread.md).

`tool.check` sees every tool call on Claude and the API backend, but only
the calls Codex and ACP agents ask about. A thread on such a backend says
so once (`h7/thread_hook_coverage`). `Hooks:Coverage(thread)` lists what
each point sees on the thread's backend now, as `{ Point, Reach }` with
`Reach` `all` or `asked`, so a guard can report the gap in its `health()`.

In schema 4 (plugin API 3) a `[schedule.<name>]` table declares a job
the plugin may set. Each needs a `why`, which H7 shows at install. A
declaration grants `schedule:jobs` and the Schedule service, so
`schedule` is never listed under `[services]`. Each job is also a
trigger, `schedule:<name>`: a due job loads a lazy plugin. A plugin
declares at most 16 jobs, and a name is lowercase letters, digits and
`_`, starting with a letter. Schema 3 refuses the table.

```toml
[schedule.refresh]
why = "Refreshes the feed every hour."   # shown at install
```

The code sets a job with `Schedule:Set("refresh", { EveryMs = 3600000 })`
and gives it a handler with `Schedule:On("refresh", fn)`. A run has 30 s
and may not ask, send or start a turn. The check refuses a `Schedule:On`
or `Schedule:Set` for a name with no declaration, and warns of a
declaration with no `Schedule:On`. See [`api/schedule.md`](api/schedule.md).

In schema 4 a `[context.<source>]` table declares a context source the
plugin provides: things a person or the agent can search and pull into
a thread, such as tickets or docs. Each needs `doc` (what it holds, at
most 200 characters, shown at install and in pickers), `model_doc`
(when the agent should search it) and `kinds`, one or more of `text`,
`diff` and `log`. Kind `skill` is kept for a later H7 and refused. A
declaration grants `context:provide` and the Context service, so
`provide` is never listed under `[services]`; a plugin that only reads
other sources lists `context` there with scope `read`. Each source is
also a trigger, `context:<source>`: the first search loads a lazy
plugin. A plugin declares at most 16 sources.

```toml
[context.tickets]
doc = "Open tickets"
model_doc = "Search open tickets by title or id."
kinds = ["text"]
```

The code serves it with `Context:Provide("tickets", { Search = fn,
Fetch = fn })`. A search has 1 s and gives at most 50 choices; a fetch
has 5 s and its text is cut at 64 KB. A handler that fails gives no
results, and the plugin's log says why. The check refuses a
`Context:Provide` for a source with no declaration, and a declaration
with no `Context:Provide`.

In schema 4 `[provides]` and `[uses]` name the interfaces H7 defines
that the plugin provides, at a version, or uses, in a range. The check
asks a provider for what the interface needs, such as the `picker`
mount. See [`api/interfaces.md`](api/interfaces.md).

```toml
[provides]
picker = "1.0"
```

The API backend's engine can offer a plugin's `[tools]` to the agent
once the server builds its factory, which has not landed yet. It offers
each one as `<plugin>_<tool>` (the API takes no dot), asks the approval
gate about each call, runs it, and shows it as `<plugin>.<tool>`. An
error reaches the model worded by its class. Claude Code, Codex and ACP
agents get them through H7's MCP endpoint for the thread, over local
HTTP, with a token for each session. Claude Code and Codex call a tool
`mcp__h7__<plugin>_<tool>`, and the transcript and the approval card
show `<plugin>.<tool>`. ACP agents name it their own way: OpenCode's
`h7_<plugin>_<tool>` shows as `<plugin>.<tool>` too. Gemini names the
tool only in its permission request, so its card shows `<plugin>.<tool>`
but its transcript row keeps Gemini's own title. Gemini's request also
carries no arguments, so the endpoint asks about the call again. An ACP
agent gets plugin tools only when it declares HTTP MCP; one that takes
only stdio gets a notice instead. The catalog's `Provider.plugin_tools` says how each backend's agent
gets plugin tools: `native`, `mcp` or `none`. Clients do not show it yet.

`h7 plugin new <name> [--dir PATH]` makes a plugin that passes the
check: a command, a key action and a setting.

The same checker is `h7-manifest` (`devtools/manifest`, over the plugin
host's `server/plugins/host/src/manifest`), for the registry scripts:

```commands
h7-manifest check <folder>  the same problems
h7-manifest json <folder>  the manifest as canonical JSON
```

The shared cases are in [`devtools/qa/fixtures/manifest/`](../../devtools/qa/fixtures/manifest/README.md).
The names shared with the plugin API and approvals are decided in
[`contract.md`](contract.md).

## Schema 2

Every key, in one file. The strings are `discord`'s own where it has the
key; the other tables show their shape.

```toml
schema = 2
# a-z, 0-9 and -, at most 40
name = "discord"
# semver, no +build
version = "0.3.0"
description = "Discord Rich Presence: what you do in H7 on your Discord profile"
authors = ["h7"]
# optional
license = "MIT"
repository = "https://github.com/hkfe/h7"
keywords = ["presence", "discord"]
changelog = "CHANGELOG.md"
# H7 ships and seeds it
default = false

[h7]
# required: plugin API range
api = "^1.0"
# optional: the oldest H7
min = "0.3.0"

[dependencies]
motion = "^0.3"

[dependencies.sparkle]
version = "^0.3"
optional = true

[conflicts.other-presence]
version = "*"
reason = "both set presence"

# the reason when asking,
# or true
[permissions]
presence = "shows what you do in H7 on your Discord profile"

[permissions.run]
programs = ["gh", "git"]
why = "reads the branch"

[load]
lazy = false
# event kinds that load it;
# "*" is refused
events = []
# globs at a folder's root,
# on session.open
files = []

[commands.celebrate]
description = "a small popup that sparkles"

[keys."ctrl+b"]
description = "the threads list"

[settings.client_id]
type = "string"
optional = true
pattern = "^[0-9]{0,20}$"
title = "Discord application id"
help = "Your own Discord app instead of h7.dev's. Leave empty for H7's."

[errors.no_client]
level = "warn"
message = "Discord is not running, so H7 is not on your profile."
help = "Open Discord; H7 connects when it starts."
```

Unknown keys are errors, except tables and keys starting with `x-`, which
are free for tools. `[exports]`, `[storage]` and `[events.<name>]` follow
[`contract.md`](contract.md).

When the plugins load, H7 checks each runtime's plugins together. Each
plugin's `[h7] api` must match the plugin API (`h7.about().api`) and its
`[h7] min` must be at most this H7. Its dependencies must be there, at
versions that match, and it must not conflict with another (of two that
conflict, the one whose name sorts later is blocked). A schema-2 plugin
that fails a check does not load, and neither does any plugin that needs
it. Each failure is a notice (`h7/plugin_api_mismatch`,
`h7/plugin_needs_newer_h7`, `h7/plugin_dep_missing`,
`h7/plugin_dep_version`, `h7/plugin_dep_blocked`, `h7/plugin_conflict`,
`h7/plugin_dep_cycle`). The rest load each after what it needs. A plugin
with an old manifest loads as it always has.

Version ranges follow Cargo's rules: `^0.3` allows `0.3.x`, `^1.2` allows
`1.x` from `1.2.0`, `~1.2` allows `1.2.x`, and ranges combine with commas
(`>=1.0, <2.0`).

### Permissions

`model`, `presence`, `agents`, `bypass`, `sessions`, `manage` and the hook
permission `guard` each take the reason as text, or `true` for none (the
prompt then says "no reason given"). `run` lists `programs` and `network`
lists `hosts`, each with an optional `why`. A plugin with `guard` loads
eagerly.

A schema-2 plugin's permissions are its `[permissions]`. Its `--!
permissions:` and `--! run:` lines no longer count: when they disagree with
the manifest, H7 says `h7/plugin_header_mismatch` and the manifest wins.
When H7 asks the user, the question ends with `(why: <reason>)` (its
first line, at most 80 characters), or `(no reason given)`; a question
about two permissions names each.

`manage` is never asked for in the app. A project folder's plugin never
gets it (H7 says so and drops it). A plugin in the user's folder gets it
only from a shell, with `h7-server plugin allow <name> manage`.

### Settings

Each `[settings.<key>]` has a `type`:

| type | value | parameters |
|---|---|---|
| `bool` | true or false | |
| `int` | a whole number | `min`, `max` |
| `float` | a number; a whole number is accepted | `min`, `max` |
| `string` | text; a whole number is accepted, as its digits | `pattern`, `min_len`, `max_len` |
| `enum` | one of `values` | `values`, `labels` |
| `list` | a list of `item`; one value is accepted as a list of it | `item`, `min_items`, `max_items`, `unique` |
| `path` | a path | `dir`, `must_exist` |
| `model` | a model alias or id | |

And for every type: `default` (required unless `optional = true`),
`optional`, `title`, `help`, `group`, `advanced`, `secret`, `reload`,
`deprecated` and `renamed_from`. An optional `string`, `path` or `model`
set to `""` reads as unset.

Plugin API 3 adds three layer keys. `folder = true` lets a repo's
`.h7/config.toml` set the setting for its folder, once the person accepts
it; `Settings:For(folder)` reads it. `thread = true` lets a chat set it;
`Settings:For(thread)` and `Settings:Get(key, thread)` read it.
`loosens = true` marks a setting that widens what the plugin does; a
folder never sets it, nor a secret or a setting with `hosts`, so `folder`
cannot go with any of them. See [Settings](../guide/settings.md).

The values live in one place: `<home>/plugins/<name>/settings.toml`, one
`key = value` line per setting (H7 0.5 kept them in `config.toml` under
`[plugins.<name>]`; H7 0.6 moves such a table into the plugin's
`settings.toml` once at start, keeps a value that file already has, and
leaves a comment in `config.toml` saying where it went; the 0.5 import
writes 0.5 values there too). H7 reads, in order: the file's key, its
`renamed_from` key, then the default. A value that does not check is
replaced by the default, with `h7/plugin_setting_invalid`; a key the
plugin does not declare gives `h7/plugin_setting_unknown`.

The catalog lists a plugin's setting as `<name>/<key>`, such as
`dispatch/model`, so two plugins with a `model` setting each keep their
own. `catalog.set` takes that id. The plugin itself, `settings.toml` and a
form's `Options` use the plain key (`Settings:String("model")`).

`/plugin settings <name>` opens the plugin's settings as a form in the
window: each setting with its title, help, value and default, the
advanced ones on `a`. `ctrl+s` saves the values changed: H7 checks each
one first and writes nothing while one is wrong (the error shows on its
field), refuses a save when `settings.toml` changed since the form opened
(`h7/plugin_settings_stale`; the form shows the file as it is now), and
removes a value equal to the default, with its `renamed_from` key and
the old table's key. `r` resets a field. A window that cannot draw forms says to
edit `settings.toml` instead. A secret shows masked: its value goes in
`secrets.toml` (below), never through the form.

`secret = true` masks a value in the UI and logs, and its value is never
read from `config.toml`: it lives in `<home>/secrets.toml`, under the same
`[plugins.<name>]` table:

```toml
[plugins.weather]
api_key = "..."
```

The plugin never sees the value. `h7.settings.api_key` is a `Secret`
handle (nil while unset, and always for a project folder's plugin):
`tostring` gives `<secret api_key>`, it cannot be stored, encoded or
emitted, and only `h7.http` accepts it, as a header value, for the hosts
the setting lists in `hosts = [...]`. `secret:format("Bearer {}")` wraps
the value. A secret setting without `hosts` is never sent anywhere.
`h7.fs.read` does not read `secrets.toml`. Like `config.toml`, the file is
yours: H7 reads it, it does not encrypt it. The value is a string (a
`renamed_from` key is read too); H7 reads the file each time, so read
`h7.settings.<key>` when you need it rather than once at load. A secret's
`pattern` and length checks are not applied to it.

On H7 0.6 the file and its `[plugins.<name>]` tables are the same (the
vault's own secrets sit beside them under `[secrets]`; the 0.5 import
carries the 0.5 values). Declare `secrets` and `net` under `[services]`.
`h7:GetService("Secrets"):Get("api_key")` returns the `Secret` handle (nil
while unset, and always for a dev folder's plugin); `Secret:Format("Bearer
{}")` wraps it. `Net:Request(method, url, headers)` takes it as a header
value, `{ Name = "Authorization", Value = secret }`, only for a URL its
setting's `hosts` lists (else `h7/denied`, before anything is sent). The
net service reads the value for the calling plugin only and marks the
header sensitive; no call ever returns it.

On 0.6, each `[services] net` `hosts` entry lets `Net:Request` reach that
host: a bare host or an origin's host by name, and a wildcard
`*.example.com` any name under `example.com` (not `example.com` itself,
which needs its own entry, and never a lookalike such as
`evilexample.com`). A wildcard never reaches a loopback or private
address; only a host named on its own does.

`Net:Request` also takes 0.5's request table, `Net:Request({ Url = url,
Method = "POST", Headers = { Authorization = secret }, Body = { ... } })`,
and `Net:Get(url, headers)` and `Net:Post(url, body, headers)` are back:
these answer 0.5's `{ Status, Headers, Body, Url, Json }` with 0.5's error
codes. A request follows up to 5 redirects, as on 0.5: every hop must be
one of the plugin's hosts and passes the private-address rule again, and a
hop to another origin drops `Authorization`, `Cookie` and every Secret
header (a hop within the origin keeps them). `Url` is the URL that
answered. A body
over `MaxBytes` (default 8 MiB, at most 32 MiB, as on 0.5) fails such a
request with `h7/net_too_large`.

### Errors

A plugin declares its error codes under `[errors.<name>]` (`<name>`:
lowercase letters, digits and single `_`). The code is `<plugin>/<name>`,
with the plugin's name as written, dashes and all (`git-sync/no_remote`).
`h7` is H7's own owner: `h7 explain --list h7` lists H7's codes, and
[Error codes](../errors.md) has each one.

In plugin API 3 (`schema = 4`) each code takes the keys of H7's own
(error codes spec 8.1):

```toml
[errors.no_repo]
title = "Not a git repository"
message = "{folder} is not inside a git repository"
next = "open a chat in a folder inside a repository"
fix = "check the folder before calling Git:Status"
doc = "The git panel was asked about a folder that is not in a repository."
class = "input"
severity = "warn"
fixer = "person"
retry = "no"
fields = ["folder"]
once = ["folder"]
```

| Key | Required | Notes |
|---|---|---|
| `title` | yes | A short, fixed line, always safe to show. |
| `message` | yes | The text, with `{field}` holes. |
| `class` | yes | What kind of failure it is ([Errors and classes](guide/errors.md)). Never `h7`: that class is H7's own bugs. |
| `severity` | yes | `info`, `warn` or `error`, never `fatal`. |
| `fields` | when a hole or `once` names one | Names only; the values come from the call. |
| `next` | unless `fixer` is `author` or `none` | What the person can do now. |
| `fixer` | no (`author`) | `person`, `author` or `none`. |
| `fix` | when `fixer` is `author` | What the author must change. The plugin log, `/plugin` and `h7 explain` show it; the person's notice does not. |
| `retry` | no (`no`) | `yes` when the same call may work later; `auto` reads as `yes`. |
| `show`, `doc`, `once`, `replaces`, `deprecated` | no | `once` names the fields that make two failures the same one. |

`caller_fault` and `link` are H7's only. Every `{hole}` in `message`,
`next` and `fix` is a name in `fields`, and so is every name in `once`.
`class = "transient"` needs `fixer = "none"` and `retry = "yes"`;
`class = "info"` needs `severity` `info` or `warn` and `retry = "no"`;
`fixer = "author"` cannot go with `network` or `backend`. H7 refuses a
manifest that breaks one of these with `h7/manifest_invalid`, at the key.

Pick the class by who must act, not by where the failure came from. A
failure you cannot explain is not `plugin`: `plugin` says your code is
wrong, and the person is told to tell you.

#### Raising one

```luau-fragment
error(h7:Error("no_repo", { folder = folder }))
```

`h7:Error(name, vars)` makes the error from the manifest: its message
and next with the holes filled, its class, severity, fixer and retry. A
field missing from `vars` reads `?`. `error(...)` raises it;
`inv:Fail(err)` answers a command with it, and `Notices:Raise(err)` shows
it as a notice. `Log:Error(err)` writes its code, message and fix to the
plugin log.

A name `plugin.toml` does not declare still makes an error, as class
`plugin` with a fix that says to declare it, and the plugin log says so
once per code and version (`h7/undeclared_code` for now; it becomes
`h7/plugin_code_undeclared`).

#### Matching one

An error a call hands back is a table with `code`, `message`, `next`,
`class`, `severity`, `fixer` and `retry`. Read the class when you care
about the kind of failure, and `h7:Is` when you care about one code:

```luau-fragment
local _, err = Git:Worktrees(folder):Await()
if err and h7:Is(err, "h7/git_not_repo") then
	return "not a repository"
elseif err and err.retry == "yes" then
	-- The same call may work later.
	return { Text = "git is busy; try again", Tone = "warn" }
elseif err and err.class == "state" then
	refresh()
end
```

`h7:Is(err, code)` also matches a code's old name, so a plugin keeps
working when H7 renames a code it matches. Until 0.7.0, `err.code` holds
the old name of a renamed code. Never match on the text of a code or a
message.

#### Whose code it is

- A plugin raises its own codes, and passes on errors it got unchanged.
  A table it writes itself with `h7/...` or another plugin's code, or an
  error whose code it changes to one, becomes `h7/plugin_code_foreign`
  (class `plugin`); its plugin log keeps the original.
- A spawned task that raises a string, or a table without a valid code,
  fails with `h7/plugin_task_failed` (class `plugin`). The person sees
  only its title; the plugin log has the text.

`h7-server plugin migrate` rewrites plugin API 2's `level`, `message`
and `help`: `level` becomes `severity`, `help` becomes `next` and `fix`,
and it adds `title`, `fields`, `class = "plugin"`, `fixer = "author"` and
`retry = "no"`. Pick a better class where one fits.

### Health

`/plugin info <name>` ends with the plugin's health. H7's own checks come
first: its `plugin.toml`, whether it loaded (and why not), its settings,
its permissions, whether the programs it runs are on `PATH`, how long it
takes to load, its errors and overruns, and its last problems. Then come
the plugin's own checks: a module that has `health(check)` calls
`check.ok`, `check.info`, `check.warn` or `check.error`, each with
`(text, code?)`. That function runs under the call budget, and an error
or an overrun shows as a failed check. Health never loads a plugin.

### Lazy loading

A plugin loads when H7 starts, unless `[load] lazy = true`. A lazy plugin
waits for its first use:

- a command in `[commands]`: `/` lists it before it loads;
- a key in `[keys]`: the window binds it before it loads;
- a tool in `[tools]`: the agent sees it before it loads, and its first
  call loads the plugin and goes on to it;
- an event kind in `load.events`: one H7 sends plugins, such as
  `thinking` or `turn_ended` (not a bus event or `settings_changed`);
- a session opening in a folder where one of `load.files` matches, such
  as `Cargo.toml` or `src/*.rs` (`*` and `?` within one part of the path);
- another plugin's `h7.require`.

It then loads into the running runtime, under its own load budget, and the
command, key or event goes on to it. A lazy plugin with no trigger is a
library. Once it has loaded it loads at start, until H7 restarts or
`plugins.disabled` changes. A command or key another plugin already has
does not load it. `load.files` patterns match names case-sensitively.

As it loads, a lazy plugin cannot set what lasts (`h7.theme`, `h7.motion`,
`h7.working_words`, `h7.key("idle", ...)`): H7 ignores the call and says
`h7/plugin_lazy_lasting`. A command or key declared in `plugin.toml`
that the plugin does not add is `h7/check_handler_missing`. A plugin with
a hook permission loads at start.

## Schema 1

No `schema` key. Only `name` is required; `version`, `description`,
`author`, `requires`, `min_h7`, `permissions`, `run` and `default` are
read, and a wrong value is a warning, not an error. The permissions are
the `--! permissions:` and `--! run:` header lines of every `.luau` file
in the folder. A folder without `plugin.toml` is read the same way, named
after the folder.

The names on a header line are separated by commas and ASCII whitespace
(spaces, tabs). A name H7 does not take is left out, with a warning from
`h7 plugin check` and a notice when the plugin loads: a permission the
service registry does not back (`index`, or `network`, which needs a
schema-2 `plugin.toml` with its hosts), and a `--! run:` name that is not
a bare program name (it must start with a letter, digit or `_`, so
`-helper` or `.tool` is left out). Earlier versions ran a program whose
name starts with `-`; see the [contract](contract.md#program-names).

## Together

The plugins of one runtime are checked together: each needs the plugin
API it names, its H7 floor, and its required dependencies in range. A
cycle blocks every plugin in it; a plugin whose dependency cannot load
cannot load either. Of two conflicting plugins, the one whose name sorts
later is not loaded. The rest load each after what it needs.
