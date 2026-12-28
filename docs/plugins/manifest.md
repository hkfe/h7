# Plugin manifest (`plugin.toml`)

Every plugin folder has a `plugin.toml`. H7 reads it before any of the
plugin's code runs: it says who the plugin is, which services it uses,
what loads it, and which commands, keys and settings it has.

This page describes schema 3, the only one H7 0.5 runs. Schemas 1 and 2
belong to plugin API v1; see [Migrating from v1](guide/migrating.md).

## Example

```toml
schema = 3
name = "weather"
version = "0.2.0"
description = "The weather where you are, in the status line"
authors = ["you"]
license = "MIT"
repository = "https://github.com/you/weather"
keywords = ["forecast"]
categories = ["status"]

[h7]
min = "0.5.0"

[services]
ui = "^2.0"
input = "^2.0"
settings = "^2.0"
tasks = "^2.0"
net = { version = "^2.0", hosts = ["api.example.com"], why = "asks for the forecast" }
secrets = { version = "^2.0", why = "your key for the forecast" }

[load]
eager = true

[commands.weather]
description = "The forecast for today"

[keys.refresh]
description = "Ask for the weather again"
keys = ["<leader>w"]

[settings.city]
type = "string"
default = "London"
title = "City"
help = "Where to look up the weather."

[settings.api_key]
type = "string"
optional = true
secret = true
hosts = ["api.example.com"]
title = "API key"

[errors.no_city]
level = "warn"
message = "No city is called {city}."
help = "Change plugins.weather.city in config.toml."
```

An unknown key is an error, except one that starts with `x-`, which is
free for your own tools. The file is at most 256 KiB.

## Name and version

| Key | Value |
|---|---|
| `schema` | `3`; required |
| `name` | lower case letters, digits and `-`, starting with a letter, at most 40 characters; required, and the same as the folder's name |
| `version` | a semantic version without `+build`; required |
| `description` | one line; required |
| `authors`, `keywords`, `categories` | lists of text |
| `license`, `repository`, `changelog` | text |
| `default` | `true` only for the plugins H7 ships and installs |
| `[h7] min` | the oldest H7 the plugin runs on; an install on an older one is refused |

These names are taken: `allowed`, `builtin`, `channel`, `claude`, `core`,
`dev`, `disabled`, `h7`, `lock`, `manager-core`, `plugins`, `registry` and
`settings`. A plugin in the library also cannot have the name of a page
under `/docs/plugins`.

## Services

`[services]` lists what the plugin uses. `h7:GetService` refuses anything
else with `h7/service_undeclared`. H7 shows the list before it installs the
plugin, and asks again when an update adds to it.

Each entry is a version range, or a table:

```toml
[services]
ui = "^2.0"
sessions = { version = "^2.0", scopes = ["read"], why = "counts each thread's turns" }
exec = { version = "^2.0", programs = ["gh"], why = "reads your pull requests" }
```

`why` is your reason, at most 200 characters, shown in the prompt. Some
services do little without a scope:

| Service | Scopes |
|---|---|
| `agents` | `read`, `start` |
| `approvals` | `observe`, `narrow` |
| `backends` | `hooks` |
| `chat` | `read`, `write` |
| `clipboard` | `read` |
| `git` | `read`, `write` |
| `history` | `usage`, `read` |
| `plugins` | `manage`, for official plugins only |
| `sessions` | `read`, `drive`, `swap`, `bypass` |
| `theme` | `define` |
| `windows` | `drive` |

The `swap` scope of `sessions` is in the nightly builds; not in 0.5.0.

Some take a parameter that narrows them:

| Service | Parameter |
|---|---|
| `exec` | `programs`: the names of the programs it may run; required |
| `net` | `hosts`: the hosts it may reach; required |
| `presence` | `providers = ["discord"]`; required |
| `fs` | `read` and `write`: paths under `$workspace`, `$data` or `$home` |

`$workspace` is every folder a thread runs in, and `$data` the plugin's own
folder. `$home` is refused for a community plugin.

The [API reference](api/index.md) has a page per service, with what each
scope and parameter allows.

### Hosts

Each entry of `hosts` is one of:

- a host, `api.github.com`: `https` on port 443 only;
- a wildcard, `*.example.com`: any subdomain, but not `example.com` itself;
- an origin, `http://localhost:8080` or `https://10.0.0.5:8443`: that
  scheme, host and port only. An address on this computer or a private
  network, or a bare IP address, needs this form.

`"*"`, an empty list, a path, and a scheme other than `http` or `https` are
refused.

## Loading

A plugin is lazy unless it says otherwise: H7 loads it the first time one of
its triggers happens.

```toml
[load]
on = ["command:weather", "key:weather.refresh"]
```

| Trigger | Loads the plugin when |
|---|---|
| `command:<name>`, `command:*` | someone runs that command, or any of the plugin's |
| `key:<plugin>.<action>` | someone presses that action's key |
| `event:Sessions.<Signal>` | that signal of Sessions fires, such as `event:Sessions.TurnEnded` |
| `file:<name>` | a thread opens in a folder with that file at its top, such as `file:Cargo.toml` or `file:*.csproj` |
| `folder:<path>` | a thread opens in a folder that matches |
| `tool:<name>` | the agent calls that tool of the plugin |

`event:` triggers for other services, and `row:` triggers, are accepted but
never fire yet; `server.log` says so.

- `eager = true` loads the plugin when H7 starts. Use it for anything always
  on screen, such as a status segment. A plugin with the `narrow` scope of
  `approvals` is always eager.
- With neither `eager` nor `on`, the plugin is a library: it loads when a
  plugin that depends on it does.
- `memory` is the most the plugin may use, such as `"128MB"`: from 4 MB to
  256 MB, and 64 MB if you leave it out.

A lazy plugin cannot set what lasts. `Theme:Register`, `Theme:Use`,
`Theme:SetMotion`, `UI:SetWorkingWords`, `Input:Idle`, and `UI:Segment` in
the status or top bar fail with `h7/lazy_lasting` while a trigger loads it.

## Commands and keys

`[commands.<name>]` needs a `description`. `/` lists the command before the
plugin has loaded, and `Input:Command` gives it its code. A command with the
name of one of H7's own is refused.

`[keys.<action>]` declares an action, and `Input:Map` gives it its code:

| Key | Value |
|---|---|
| `description` | what it does, shown in the key help; required |
| `keys` | the default keys, such as `["ctrl+b"]` or `["<leader>g s"]`; required, and `[]` binds none |
| `mode` | `global` (the default) or `surface`, while one of the plugin's floats, screens or splits has the focus |

`composer` and `transcript` are reserved modes: they act as `global` for
now, with a warning from `h7 plugin check`.

Some keys are H7's own, such as `ctrl+c` and `ctrl+w`, and no action gets
them; `h7 plugin check` warns about one. Users change the rest in
`config.toml`, by the action's id:

```toml
[keys]
"weather.refresh" = "<leader>f"
```

A command or key the code adds without declaring it fails with
`h7/lazy_undeclared`.

## Tools

In the nightly builds; not in 0.5.0. 0.5.0 refuses a manifest with
`[tools]` or the `tools` service.

`[tools.<name>]` declares a tool the agent can call, and `Tools:Register`
gives it its code. It needs the `tools` service.

```toml
[tools.forecast]
description = "The forecast for a city"
read_only = true
input = { type = "object", properties = { city = { type = "string" } }, required = ["city"] }
```

`input` is a JSON Schema for an object. `timeout_ms` is 30000 unless you set
it, and at most 600000. A plugin has at most 32 tools. The agent sees
`mcp__h7__<plugin>_<tool>`, at most 64 characters. Only Claude Code threads
get plugin tools.

## Settings

Each `[settings.<key>]` has a `type`:

| Type | Value | Parameters |
|---|---|---|
| `bool` | true or false | |
| `int` | a whole number | `min`, `max` |
| `float` | a number | `min`, `max` |
| `string` | text | `pattern`, `min_len`, `max_len` |
| `enum` | one of `values` | `values`, `labels` |
| `list` | a list of `item` | `item`, `min_items`, `max_items`, `unique` |
| `path` | a path | `dir`, `must_exist` |
| `model` | a model alias or id | |

Every type also takes:

- `default`, required unless `optional = true`;
- `title`, `help`, `group` and `advanced`, for the settings form;
- `folder = true`: a repository's `.h7/config.toml` may set it;
- `renamed_from`: the key it had before, which is still read;
- `deprecated` and `reload`;
- `secret` and `hosts`, below.

Values are in `config.toml`:

```toml
[plugins.weather]
city = "Lisbon"
```

H7 takes the value there, then the one under `renamed_from`, then the
default. A value that does not check counts as the default. Read a setting
with the [Settings](api/settings.md) service: `Settings:String("city")` is a
live value, so the plugin follows an edit without a restart. An optional
setting with no default needs a `Maybe` getter, such as
`Settings:MaybeString`.

`/plugins` edits the settings in a form: `enter` on the plugin, then `s`. In
the nightly builds; not in 0.5.0, where you edit `config.toml`.

### Secrets

`secret = true` keeps a value out of `config.toml`, the screen and the logs.
It needs the `secrets` service. The user puts the value in
`~/.h7/secrets.toml`:

```toml
[plugins.weather]
api_key = "..."
```

The plugin never sees the text. `Secrets:Get("api_key")` gives a handle, or
nil while it is not set. `handle:Format("Bearer {}")` wraps it, and only Net
takes it, as a header value, for the hosts in the setting's `hosts`. Each of
those must also be in `net`'s `hosts`. Without `hosts` it is sent nowhere.
H7 does not encrypt `secrets.toml`, and Fs never reads it.

## Errors

A plugin declares the problems it can report under `[errors.<code>]`, with
the code in lower case letters, digits and `_`. Users see it as
`<plugin>/<code>`; H7's own codes start with `h7/`.

- `message` is required, `help` says what to do, and `level` is `info`,
  `warn` or `error`, which is the default.
- `{name}` in the message or help is filled in from the call.

`Log:Problem("no_city", { city = "Atlantis" })` shows it, and `Log:Fail`
shows it and stops the handler. At most 5 problems per plugin show every 10
seconds; the last 50 are kept, and `/plugins` shows them with the plugin's
log.

## Dependencies and exports

```toml
[dependencies]
motion = "^0.5"

[dependencies.places]
version = "^1.0"
optional = true

[exports]
version = "1.0.0"
```

An install brings the dependencies along, and they load first.
`Plugins:Get("motion")` returns what the other plugin exports. It fails with
`h7/dep_missing` or `h7/dep_version` for a required one, and is nil for an
optional one that is not there.

`[exports]` is for a plugin others use: `version` is the version of what it
exports, and `src/exports.luau` declares it as `export type Exports`. See
[Plugins](api/plugins.md).

`[conflicts.<plugin>]` takes a `version` and a `reason`. It is recorded, but
H7 0.5 does not stop two such plugins from running together.

Ranges follow Cargo's rules: `^0.3` allows `0.3.x`, `^1.2` allows `1.x` from
`1.2.0`, `~1.2` allows `1.2.x`, and commas combine them (`>=1.0, <2.0`).

## Storage

`[storage] quota` is how much the plugin may keep: 1 MB unless you set it,
and at most 64 MB. Each `[storage.stores.<name>]` is one store:

```toml
[storage]
quota = "4MB"

[storage.stores.seen]
scope = "global"
version = 1
record = true
schema = { city = "string", at = "number" }
```

`scope` is `global`, `folder` or `thread`. [Storage](api/storage.md) has
every key. Sizes are `B`, `KB`, `MB` or `GB`, in steps of 1024.

## Checking it

```commands
h7 plugin check [folder...]  check plugins without running them (default: the current folder)
h7 plugin check --fix  format the code first
h7 plugin new <name> [--with ui,storage]  a new plugin that passes the check
```

`h7 plugin check` reads the manifest and the folder's layout, then checks
types, style and lint, and that the README and changelog cover what the
manifest declares. It exits 1 if a folder has an error. `--with tools` is in
the nightly builds; not in 0.5.0.

The cases every manifest reader must agree on are in
[`qa/fixtures/manifest/`](../../qa/fixtures/manifest/README.md).
