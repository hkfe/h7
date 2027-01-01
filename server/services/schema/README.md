# The service schema

Every service H7 offers is declared once here, in TOML (spec 9.1). The
generator `h7-services-gen` (`server/services/gen`) reads every `*.toml`
in this folder, in `local/` (see Local services) and in `errors/` (see
Error codes and areas) and emits:

| Output | Where | Who uses it |
|---|---|---|
| `.proto` files, package `h7.svc.<key>` | `proto/h7/svc/` | the wire (ProtoWire payloads), protobuf-es |
| Rust: prost types, one trait per service, `dispatch`, remote traits and senders, the registry, typed errors, Luau bindings, `DESCRIPTORS` | `h7-services-api` (`server/services/api`), the one crate that runs `h7_services_gen::build::rust`; everything else depends on it | services (Plan 7), Warden (Plan 4), gateway (Plan 8), plugins (Plan 10, with the `luau` feature) |
| `.d.luau` per service and a bundle | `luau/` | plugin authors, luau-lsp |
| TS clients over protobuf-es types, the `ACTIONS`, `CLIENT_COMMANDS` and `CAPABILITIES` tables | `ts/` | `sdk/ts` (Plan 12) |
| Markdown: one page per service, permissions | `docs/` | people |
| The reference page of every error code | `docs/errors.md` in the repo, with `--errors-page docs/errors.md` (error codes spec 13) | people |

Add an editor hint as the first line of each file: `#:schema ./schema.json`.

The generator also writes `rust/` under `--out`: that copy is the reference used by the golden tests. Crates get the Rust through `h7-services-api`.

Service traffic rides the frozen envelope as `h7.svc.common` payloads: `Call` (method or remote name plus encoded args), `Reply` (ok bytes or a `ServiceError`), `StreamClose` and `Event` (event or one-way remote name plus encoded body). The table is in the Plan 5 "Contracts this plan owns" section; the generated code builds and reads them.

## A file

A file describes one service, or holds only shared errors.

```toml
#:schema ./schema.json
[service]
name = "Notes"
key = "notes"
version = "1.0.0"
doc = "Short notes pinned to a thread."

[enums.Color]
doc = "A note's color."
values = { yellow = 1, blue = 2 }

[types.Note]
doc = "One note."
fields = { id = { n = 1, type = "string" }, text = { n = 2, type = "string" }, color = { n = 3, type = "Color" }, thread = { n = 4, type = "address?" } }

[calls.add]
doc = "Pins a note to a thread."
args = { thread = { n = 1, type = "address" }, text = { n = 2, type = "string" } }
returns = { note = { n = 1, type = "Note" } }
requires = { tool = "notes:write", workspace = "read" }
errors = ["h7/note_too_long", "h7/conflict"]

[calls.list]
doc = "Streams a thread's notes."
args = { thread = { n = 1, type = "address" } }
returns = { note = { n = 1, type = "Note" } }
stream = true
requires = { tool = "notes:read" }

[events.added]
doc = "A note was pinned."
visibility = "replicated"
log = true
fields = { note = { n = 1, type = "Note" } }

[errors.note_too_long]
title = "The note is too long"
doc = "Notes are short."
message = "a note holds at most {max} characters"
next = "shorten it, or split it into two notes"
fields = { max = { n = 1, type = "u32" } }
class = "input"
severity = "error"
fixer = "person"
retry = "no"

[remotes.drafting]
doc = "A client is writing a note."
kind = "unreliable"
direction = "client-to-server"
args = { thread = { n = 1, type = "address" } }
rate = "10/s"
coalesce = "latest"

[nodes.Pinboard]
doc = "A thread's notes, as clients see them."
path = "thread/{thread}/notes/board"
visibility = "replicated"

[nodes.Pinboard.props]
count = { n = 1, type = "u32", visibility = "replicated", coalesce = true }
last = { n = 2, type = "Note?", visibility = "replicated" }
owner_grant = { n = 3, type = "bytes", visibility = "server-only" }

[actions.pin]
label = "Pin a note"
doc = "Pins the text in the input to the thread as a note."

[scopes.read]
doc = "See a thread's notes."
basic = true

[scopes.write]
doc = "Pin notes to threads."
implies = ["read"]

[scopes.drafting]
doc = "Tell others you are writing a note."
```

A file without `[service]` holds only `[errors]`, which any call may name:

```toml
#:schema ./schema.json
[errors.conflict]
doc = "Someone else changed it first."
message = "it changed while you edited it"
next = "reload it and try again"
title = "It changed while you edited it"
class = "state"
severity = "error"
fixer = "person"
retry = "no"
```

## `[service]`

| Key | Meaning |
|---|---|
| `name` | PascalCase. The Luau `h7:GetService` name, the Rust trait `<Name>Service`, the TS class `<Name>Client`. |
| `key` | snake_case; not `common`, a Rust keyword, or `pb`, `rt`, `registry`, `errors` or `luau` (modules of the generated Rust). The Protobuf package `h7.svc.<key>` and the default tool area. |
| `version` | semver of this service's surface. `.d.luau` shows `@since <major>.<minor>`. |
| `doc` | One or more lines; the first line is the summary. |
| `local` | `true` for a runtime-local service (see Local services). Default false. |

## Fields

Every field is `name = { n = <number>, type = "<type>", doc = "...", secret = false }`. Names are snake_case. Only the args of a `vault = true` call may set `secret` (see Secrets).

| Type | Wire | Rust | Luau | TS (protobuf-es) |
|---|---|---|---|---|
| `bool` | bool | bool | boolean | boolean |
| `i32` `i64` `u32` `u64` | int32 int64 uint32 uint64 | same | number | number / bigint |
| `f64` | double | f64 | number | number |
| `string` | string | String | string | string |
| `bytes` | bytes | `Vec<u8>` | buffer | Uint8Array |
| `address` | string (`h7://owner/node/kind/id`) | String | string | string |
| `time` | uint64, ms since the epoch | u64 | number | bigint |
| `Name`, `key.Name` | a type or enum of this or another service | prost type | `<Service><Name>` | generated type |
| `list<T>` | repeated | `Vec<T>` | `{ T }` | `T[]` |
| `map<string, T>` | map | `BTreeMap<String, T>` | `{ [string]: T }` | `{ [key: string]: T }` |
| `T?` | proto3 `optional` (messages always have presence) | `Option<T>` | `T?` | `T \| undefined` |

A list or map is never optional and never holds another list, map or optional. A type may hold itself only through a list or map. Type strings have no spaces, except one optional space after the comma in `map<string, T>`. Luau numbers are 64-bit floats: an `i64`, `u64` or `time` above 2^53 loses precision in Luau (the Rust and TS sides keep every bit).

## `[types.<Name>]` and `[enums.<Name>]`

Types are messages: `doc` and `fields`. Enums are `values = { name = number }`, numbered from 1; 0 is always "unspecified". In Luau an enum is a string union of its value names.

## `[calls.<name>]`

| Key | Meaning |
|---|---|
| `args`, `returns` | Fields of `<Name>Request` and `<Name>Reply`. In Luau the args are positional, in number order; a reply with one field returns that field, none returns nil, more returns a record. |
| `requires` | The grant facts it needs (spec 8): `tool` (default `<key>:<name>`, written `<key>:<scope>`; see Tools and scopes), `workspace` (`none`, `read`, `write`), `tokens` (charges the token budget), `wall_clock` (charges the wall-clock budget), `spawns` (starts child threads, so it counts against concurrency), `isolation` (`I0` to `I4`: the most isolated level a caller may run at and still make the call; `I0` is trusted callers only, the default `I4` is anyone). Expiry and owner are checked on every envelope, so they are not listed per call. The Warden checks these before dispatch; this is the only permission list. |
| `errors` | Codes it can fail with besides the built-in ones (`h7/bad_argument`, `h7/bad_request`, `h7/busy`, `h7/denied`, `h7/internal`, `h7/unknown_method`), each declared in some file. |
| `stream` | Replies are a stream of `returns` messages (Luau `Stream<T>`, TS `AsyncIterable`). |
| `vault` | Its args go straight to the vault: the Warden never logs them and audits the call without its payload. Only a vault call's args may hold a secret. |
| `status` | `served` (the default) or `parked`: a parked call is in the generated types but fails `h7/parked` when called (spec 7.6). |

## `[events.<name>]`

`fields`, `visibility` (`replicated` or `server-only`, required), `log` (written to the thread's log as a `LogEntry` of kind `<key>.<event>`). Clients see only replicated events; plugins, which run on the server, see every event. An event never holds a secret.

`summary` (logged events only) is the one line a client shows for the entry, with `{field}` for a field's value; each field it names is a scalar (not bytes) or an enum. Leave it out and the generator builds one from the doc's first sentence and up to two of the first such fields. The generated `KINDS` (Rust `registry::KINDS`, TS `kinds.ts`) lists every log kind with its event message and summary.

## `[errors.<name>]`

`code` (default `h7/<name>`), `message` (`{field}` fills in a details field: required, not bytes), `next` (the next step for the person), `doc`, and in service files `fields` (scalars only; not `source`, `backtrace` or a Rust keyword). The generator turns them into a `thiserror` + `miette` enum per service, the `ERRORS` registry and the reference page of every code, `docs/errors.md` (written by `--errors-page <file>`, which writes nothing else; with `--check` it fails when the page is stale). Every code, service codes included, is also written into `h7-errors` (`server/errors/src/gen/`): `specs.rs` holds `BUILTIN` with each code's keys, and `RENAMED` and `RETIRED` from `errors.lock`; `codes.rs` holds one constant per code. The same codes, with the same keys and old names, go into the code tables: `sdk/ts/src/gen/errors.ts` (`CODES`, `RENAMED`, `RETIRED`, `Codes` and the types), `server/services/schema/gen/errors.json`, `codes.py` in `packaging/h7up` and `packaging/h7pkg` (with the exit status of each class) and `devtools/docs/types/services/Errors.d.luau` (`ErrorCode` and `ErrorClass`). The `regen` label rewrites them.

Every code is also classified (error codes spec 6), with these keys:

| Key | Meaning |
|---|---|
| `title` | A short, fixed line, always safe to show. Required with the class keys. |
| `class` | What kind of failure: `input`, `grant`, `config`, `setup`, `network`, `backend`, `plugin`, `state`, `limit`, `transient`, `h7` or `info`. |
| `severity` | `info`, `warn`, `error` or `fatal` (the process or session cannot go on). |
| `fixer` | Who can fix it: `person`, `author` (the plugin's author), `h7` (H7's maintainers) or `none` (it heals itself). |
| `retry` | `no`, `yes` (the same request may succeed later) or `auto` (H7 already retries). |
| `show` | What may reach a window: `message` (the default), `title` or `log`. |
| `fix` | What the fixer must change. Required when `fixer = "author"`. |
| `once` | The fields that make two occurrences the same problem. |
| `caller_fault` | `true` when the request itself was wrong, so whoever sent it fixes it. Only for `input` and `grant`. |
| `link` | `fatal`, `unpaired` or `attach`: how the SDK's link loops treat it. Only for the `wire`, `sdk` and `core` areas. |
| `since` | The version it first appeared in. Default: when it entered `errors.lock`. |
| `deprecated` | The release that removes it. |
| `replaces` | Old codes it takes over, `h7/<name>` or a name of the old `h7::<area>::<name>` namespace; `errors.lock` keeps each as renamed. |
| `area` | Its area when not its service's own (service files only). |

Every entry sets `class`, `severity`, `fixer` and `retry`, and a `title` and a `doc`. `next` is required unless `fixer` is `none` or `author`. Every `{hole}` in `message`, `next` and `fix`, and every name in `once`, is a field of the code.

The generator refuses a classified code that breaks a rule of error codes spec 6.7, shared with the plugin host through `h7-errors-model` (`server/errors/model`):

1. `class = "h7"` needs `fixer = "h7"`.
2. `class = "transient"` needs `fixer = "none"` and `retry` `yes` or `auto`.
3. `class = "info"` needs `severity` `info` or `warn` and `retry = "no"`.
4. `severity = "fatal"` needs `retry = "no"`.
5. `fixer = "author"` needs a `fix`, and a class other than `h7`, `network` or `backend`.
6. Every `{hole}` names a field, and so does every name in `once`.
7. `show = "log"` is never `severity = "fatal"`.
8. A plugin code never uses `fixer = "h7"`, `severity = "fatal"`, `caller_fault` or `link`.
9. `link` is only for the `wire`, `sdk` and `core` areas, and needs `retry = "no"`.
10. `caller_fault = true` needs class `input` or `grant`.

## Error codes and areas

Every code belongs to an area (error codes spec 5.2), with a name, a prefix, a doc and the folder that owns it. A service is an area of its own: its key, with the prefix `<key>_`. A service file's codes are in its area unless an entry sets `area`.

Codes that belong to no service are declared in `errors/<area>.toml`. Such a file holds only `[area]` and `[errors]`, and its codes have no typed `fields`: their holes are the ones the raise site fills, listed per area in the generator (`{hint}` for `backend`; `{plugin}`, `{tool}` and `{name}` for an area that lists none), and an empty `message` means the raise site's text. Every one of them sets the class keys. Of these, only the `core` area's codes reach the service emitters: they go into the services registry `ERRORS` and the docs table. The code tables hold every code.

```toml
#:schema ../schema.json
[area]
name = "wire"
prefix = "wire_"
doc = "ProtoWire links between nodes and to clients."
owner = "server/wire"

[errors.wire_busy]
title = "The link is busy"
next = "nothing to do: it retries by itself after the wait it was given"
doc = "The peer's credit is used up. The sender waits for the time in the reply before it sends again."
class = "transient"
severity = "warn"
fixer = "none"
retry = "auto"
```

| `[area]` key | Meaning |
|---|---|
| `name` | snake_case, and the file's name: `errors/wire.toml` declares `wire`. Not a service key. |
| `prefix` | Every new code's name starts with it. Empty only for a closed list (`core`, the codes any call can end in: a call names them without its service declaring them). |
| `doc` | What its codes are about. |
| `owner` | The folder that owns its codes. |

A file under `errors/` without `[area]` is named after a service key and adds codes to that service's area.

## `errors.lock`

`errors.lock`, beside `fields.lock`, lists every code the schema has ever declared (error codes spec 7.4), one line each:

```text
"h7/busy" = { since = "0.6.0" }
"h7/limited" = { since = "0.6.0", renamed = "h7/backend_limited", alias_until = "0.7.0" }
"h7/git_denied" = { since = "0.5.0", retired = "0.6.0", replaced_by = "h7/tool_not_granted", doc = "0.5 Git API: the plugin lacked the git permission." }
```

- A code in the lock is grandfathered; a code new to it must start with its area's prefix.
- A code named in another's `replaces` is kept as `renamed`, with `alias_until` set to the next minor release.
- A code that goes without a `replaces` is marked `retired` by hand, with `replaced_by` when there is one and an optional one-line `doc`.
- A renamed or retired name is never declared again.

`--write-lock` writes it with `fields.lock` and adds new codes; a build fails when it is out of date. A schema without an `errors.lock` is not checked against one, and its first `--write-lock` grandfathers every code it declares: the prefix rule applies only against a lock on disk.

## `[remotes.<name>]`

| Key | Meaning |
|---|---|
| `kind` | `event` (RemoteEvent, one-way), `function` (RemoteFunction, client asks, server answers), `unreliable` (may drop or coalesce). |
| `direction` | `client-to-server`, `server-to-client` or `both`; required for event and unreliable, absent for function. |
| `args`, `returns` | `returns` only for a function. |
| `requires` | As for calls; the default tool is `<key>:<name>`, shared with a call of the same name. |
| `rate` | `N/s` or `N/m`, per session, required; digits only, no sign or spaces. |
| `coalesce` | Unreliable only, and required there: `latest` or `drop`. |

Remotes cross to clients, so they never hold a secret. Plugins are server-only and do not get remotes.

## `[nodes.<Name>]`

State-tree node types (spec 9.2): `doc`, `path` (kind/id pairs under `h7://<owner>/<node>/`; an id may be `{name}`; the kind `node` is reserved), `visibility`, `children` (node types that may sit below it: `Name` for one of this service, `key.Name` for one of another service, such as `tree.Prompt`), and `props`: `name = { n, type, visibility, coalesce, doc }`. A property never holds a secret. Every node and property says `replicated` or `server-only`. A server-only node has only server-only properties. A replicated node also gets `<Name>View`, holding only its replicated properties: that is all a client ever receives.

## `[actions.<name>]`

A client action that keys bind to, such as sending the message or opening the model picker. Its id is `<key>.<name>` (`actions.send`); the name is snake_case. Each client keeps its own key bindings, but binds them to these shared ids, so every client names an action the same way.

| Key | Meaning |
|---|---|
| `label` | Required. What clients show for it, in the server's words ("Send", "Pick a model"). |
| `doc` | What it does: the help clients show. |
| `keys` | Its default keys (`["ctrl+b"]`). Most actions leave this out, and each client picks its own keys. The catalog lists every action, with these keys, in `catalog/main.actions`. |

The example file above declares `notes.pin` this way.

The generator refuses an action whose name is not snake_case, one without a label, one with a blank default key, and an id another service already declares. It emits Rust `registry::ACTIONS` (every `ActionInfo { id, service, label, doc, keys }`, sorted by id) with `registry::action(id)`, the TS `ACTIONS` table and `ActionId` type (`ts/actions.ts`), and an Actions section on the service's docs page. The core set lives in `actions.toml`.

## `[client_commands.<name>]`

A `/` command a window runs itself, because it only changes the window: `/clear`, `/resume` and `/quit` (contract spec 6.5). The name is what the person types, without the slash, and is snake_case. Every other `/` line goes to the server.

| Key | Meaning |
|---|---|
| `label` | Required. What clients show for it, in the server's words. |
| `doc` | What it does: the help clients show. |
| `action` | Required. The id of the client action it runs (`actions.quit`). |

The generator refuses a name that is not snake_case, one a server built-in command has (`/help`, `/model` and the rest in `SERVER_COMMANDS`, `validate.rs`; `/quit` stays both for one release), one another service already declares, one without a label, and an action no service declares. It emits Rust `registry::CLIENT_COMMANDS` (every `ClientCommandInfo { name, service, label, doc, action }`, sorted by name) with `registry::client_command(name)`, the TS `CLIENT_COMMANDS` table and `ClientCommand` type (`ts/actions.ts`), and a Client commands section on the service's docs page. The catalog lists them in `catalog/main.commands` with the source `client`, ahead of every other command. The set lives in `actions.toml`.

## `[reserved]`

The keys H7 keeps for itself (plugin API v3 spec 10.2). One file has it: `actions.toml`.

| Key | Meaning |
|---|---|
| `core` | Keys H7 uses in every mode (`ctrl+c`). No action takes one. |
| `input` | Keys the composer, the cards and the lists answer to (`enter`). With any plain character, only a plugin's own surface takes one. |

Each is one key as the keymap writes it: lower case, no spaces, no `<leader>`, not a plain character, and listed once. The generator refuses any other, and a second file with `[reserved]`. It emits Rust `registry::RESERVED_CORE_KEYS` and `registry::RESERVED_INPUT_KEYS` with `registry::key_reserved(first, surface)` and `registry::reserved_start(chord, surface)`, the TS `RESERVED_KEYS` (`ts/actions.ts`), and a Reserved keys section on the service's docs page. `h7 plugin check` warns about a plugin key that starts with one, the catalog leaves out a person's `[keys]` chord that does (`h7/config_key_reserved`), and `@h7/client`'s keymap drops it.

## `[scopes.<name>]`

A scope is a part of the service a plugin may be granted (spec 7.1). Its tool is `<key>:<name>`, and it holds every call and remote whose `requires.tool` is that tool. Names are snake_case. The example file above declares three: `read` (basic, holds `notes.list`), `write` (holds `notes.add`, and includes `read`) and `drafting` (holds the remote `drafting`, whose default tool is `notes:drafting`).

| Key | Meaning |
|---|---|
| `doc` | Required. What the person is agreeing to, in plain words. Shown at install and in `/plugin`. |
| `basic` | Granted when a plugin declares the service, without `scopes = [...]`. Default false. |
| `implies` | Other scopes of this service it includes. Default none. |
| `grantable` | Whether a plugin may hold it at all. Default true. |
| `sensitive` | Granting it on update needs fresh consent. Default false. |
| `consent` | `none`, `install` (asked at install) or `first_use` (asked the first time a default plugin uses it). Default `none`, or `install` when sensitive. |
| `eager` | Declaring it loads the plugin at start. Default false. |
| `tiers` | Registry tiers that may declare it: `official`, `verified`, `community`, `unverified`. Default every tier. |

The generator refuses:

- a scope without a doc, an `implies` entry that is not another scope of this service, and a tier it does not know;
- a basic scope that is not grantable, or that holds (itself or through `implies`) a `workspace = "write"` call or a call with an `isolation` below `I4`;
- a sensitive scope with `consent = "none"`;
- a scope that holds a `workspace = "write"` call and has no consent.

## `[params.<name>]`

A list a plugin declares next to the service, such as `hosts = [...]` for `net` or `read = [...]` paths for `files`. Names are snake_case.

| Key | Meaning |
|---|---|
| `kind` | Required. `paths`, `programs`, `hosts`, `enum-list` or `tool-list`. |
| `required` | A plugin that declares the service must set it. Default false. |
| `values` | The values it may hold. Required for `enum-list`, and only there. |
| `token_tiers` | Paths only: tokens only some tiers may use, with those tiers, as `{ "$home" = ["official"] }`. |

## `[hooks.<key>]`

A hook point (plugin API v3 spec 8.1): a fixed moment where plugins act as one ordered chain, such as `tool.check` before a tool runs. It lives in the file of the thing it guards. A plugin's manifest names it by its key (`[hooks.tool_check]`), which grants its scope; Luau names it by its dotted `name`. Keys are snake_case, and no two services share a key or a name.

For example (it needs a `HookVerdict` enum, a `ToolCheck` type and a `hooks:check` scope beside it, so it has no `toml` tag and the README's example test leaves it out):

```
[hooks.tool_check]
name = "tool.check"
doc = "Before a tool runs: a plugin may stop it or make H7 ask the person first."
scope = "hooks:check"
input = "ToolCheck"
verdicts = ["pass", "ask", "deny"]
combine = "strictest"
deadline_ms = 250
fail = "ask"
fail_choices = ["ask", "deny"]
```

| Key | Meaning |
|---|---|
| `name` | Required. Its public name in Luau and docs: snake_case parts joined by dots. |
| `doc` | Required. What a plugin may do there. |
| `scope` | Required. The scope a plugin must hold, `<key>:<scope>`, declared by that service. |
| `input` | Required. What a handler gets: a type in the same file. |
| `verdicts` | Required. What a handler may answer: values of the file's `HookVerdict` enum, each one H7 runs (`pass`, `ask`, `deny`, `rewrite`, `add_context`, `block`, `continue`). |
| `combine` | Required. `strictest` (deny over ask over pass; the chain stops at the first deny), `sequence` (each hook sees the last one's output) or `first` (the first verdict other than pass wins). |
| `deadline_ms` | Required. One deadline for the whole chain, 1 to 5000. |
| `fail` | Required. What a fault (an error, a timeout or a bad verdict) or a lost holder counts as, by default. |
| `fail_choices` | Required. What a plugin may pick instead with `fail = ...` in its manifest. |

The generator refuses:

- a `HookVerdict` value named `allow`, `approve` or `accept`, in a file with a hook point: a plugin never answers allow;
- a verdict that is not a value of the file's `HookVerdict`, or not one H7 runs, and `add_context` in a file without a `ContextChip` type (the verdict carries one);
- a `strictest` point that lists anything but `pass`, `ask` and `deny`;
- a `fail` or `fail_choices` value that is not one of the point's verdicts, and on a `strictest` point, `pass` in either: a fault never lets a request through;
- a `deadline_ms` of 0 or above 5000;
- a `scope` that is not a declared `<key>:<scope>`;
- an `input` that is not a type in the same file, or that holds a type of the `backends` service at any depth (plugin API v3 spec 5.2);
- a hook point in a local service, or in a file without `[service]`.

It emits Rust `registry::HOOKS` (every `HookInfo { key, service, name, scope, input, verdicts, combine, deadline_ms, fail, fail_choices }`, sorted by key) with `registry::hook(key)` and `registry::hook_named(name)`, a Luau verdict union per point (`<Service><Key>Verdict`, such as `ThreadToolCheckVerdict = "pass" | "ask" | { Ask: string } | { Deny: string }`), the TS `HOOKS` table and `HookPoint` type in the service's file, and a Hook points section on the service's docs page and its plugin API reference page.

## Levels: `level`, `since`, `deprecated`

Calls, events and hook points take four more keys (plugin API v3 spec 16.5). Each is optional; a call, event or point without them is stable. The generator checks and carries them; spec 16.5 says how `plugin check` and the registry use them.

```
[calls.complete]
doc = "Ask the thread's backend for one completion."
level = "internal"
internal_for = ["h7-titles"]
since = "3.2"
deprecated = { since = "3.4", use = "Models.Complete", removal = "4.0" }
```

| Key | Meaning |
|---|---|
| `level` | `stable` (the default: every plugin may use it), `proposed` (only a dev plugin may use it) or `internal` (only the plugins `internal_for` names). |
| `internal_for` | The plugins an `internal` one is for, by name. Required with `internal`, and only with it. |
| `since` | The release it first appeared in, such as `3.2`. Unset, the Luau `@since` tag is the service's version. |
| `deprecated` | `{ since, use, removal }`: the release that deprecated it, what to use instead (optional) and the release that removes it. |

The generator refuses `internal` without `internal_for`, `internal_for` on a level other than `internal`, an empty or repeated plugin name, a release that is not `<major>.<minor>` or `<major>.<minor>.<patch>`, a `removal` that is not after the deprecation's `since`, a deprecation `since` before the item's own `since`, and an empty `use`.

Rust `registry::METHODS`, `EVENTS` and `HOOKS` carry `level`, `internal_for`, `since` and `deprecated` (`Deprecated { since, instead, removal }`, `instead` being the schema's `use`). `grants.json` gives a call each key only when it is set. The `.d.luau` file tags each with `@proposed` or `@internal for <plugins>`, `@since` and `@deprecated`, and the docs pages add a line to its section.

## Tools and scopes

Every tool a call or remote requires is `<key>:<scope>`: `<key>` is a schema service and `<scope>` a scope that service declares. Most calls require a scope of their own service, but a call may require another service's scope (`plugins.reply` requires `prompt:reply`). A service that declares no scopes yet is checked only for the key half; once it declares one, every tool naming it must name a declared scope.

The only exceptions are the legacy tools, listed by name in the generator's `LEGACY_TOOLS` (`server/services/gen/src/ir.rs`): `logs:read` and `server:stop`. Paired clients store these names, so they keep them. Neither is grantable to a plugin.

The generator writes the scopes and params of every service, local ones too, three ways: `registry::GRANTS` in the Rust build (a scope's `methods` are the `<service>.<call>` names that require its tool), `server/services/schema/gen/grants.json` with the same data and each call's tool, workspace, isolation and `status`, and `server/services/schema/gen/gate_policy.json`, the served wire calls and client-sent remotes with their tools and argument field numbers, for a client that checks what its embedded web page sends. Each service also gets a committed `devtools/docs/types/services/<Name>.d.luau`, where a parked call carries `@parked`, and a Permissions section on its docs page. The `regen` label rewrites the committed files, and `code_tables_are_fresh` fails when one is stale, missing or no longer generated.

## Local services

The runtime-local services (`UI`, `Input`, `Settings`, `Tasks`, `Theme`, `Log`) run inside the plugin runtime, not on the wire. Each has a file under `local/` with `local = true` in `[service]`, and holds only `[service]`, `[scopes]` and `[params]`. A file under `local/` must set `local = true`, and only a file there may.

The wire outputs (Protobuf, the Rust services, TS) and the plugin host's `SERVICES` table skip local services, and they have no capability. A local service still shares the key space: no two services, local or not, have the same key.

## Capabilities

Every wire service gives one feature capability, `<key>.v<major>`, with the major taken from its `version` (`actions` at 1.0.0 is `actions.v1`). The generator emits the sorted list as Rust `registry::CAPABILITIES` and TS `CAPABILITIES` (`ts/capabilities.ts`).

The generated list is an upper bound: every service the schema knows. It is not what a server sends. The handshake uses it this way:

- **Server.** The gateway's client acceptor appends to `Welcome.features` only the capabilities of the services that run on this node, taken from `CAPABILITIES`. A disabled or absent service is not listed, so the rule "clients show only listed features" can hide a feature.
- **Client.** The client sends its own generated `CAPABILITIES` in `Hello.features`. The acceptor refuses the connection when the client lists a service key the server also has, but with another major (`thread.v1` against `thread.v2`): refusal `h7/wire_version`, with a message that names the side to upgrade (the side with the lower major). A service key that only one side knows is not a refusal: the client hides that feature. This is the "deny over warn" rule of the parity design: a ProtoWire version match alone does not catch a service major bump.
- **Who does it.** Nothing sends or checks capabilities yet. The server half belongs to the gateway client acceptor (Plan 8 Task 17), the client half to the `@h7/client` hello in `sdk/ts` (sdk parity track). Until both land, a service major bump must also bump the ProtoWire version.

Action labels reach clients at build time, through `ACTIONS` in `@h7/client`, not over the wire. An `actions.toml` wording change shows in a client only after it is rebuilt; the exact version match above keeps the two in step. If labels must change without a client release, they move into the state tree later.

## Secrets

Secrets live in the vault and never travel in logs, replicas or envelopes (spec 8). `secret = true` marks a field that holds one, and it may sit only in the args of a call marked `vault = true`, directly or inside a type. Anywhere else (other call args, replies, events of either visibility, node properties, remotes, error details) the generator refuses the schema. The Warden hands a vault call's args straight to the vault, never logs them and audits the call without its payload. `registry::SECRET_FIELDS` lists every secret field so anything that shows a payload redacts it.

## Field numbers and `fields.lock`

Numbers are `1..=536870911`, outside Protobuf's `19000..=19999`, unique per message. `fields.lock` records every number ever used:

- a field keeps its number forever; renumbering is refused;
- a field keeps its type, except that it may become optional (`T` to `T?`); any other type change is refused;
- a removed field's number is retired (written as `reserved` in the `.proto`) and never reused, by any name;
- a field added to a message already in the lock must be optional (`?`, a list or a map);
- a removed message or enum keeps its numbers, retired.

A crate's `build.rs` only checks the lock. To update it after a schema change:

```
cargo run -p h7-services-gen -- --schema server/services/schema --lock server/services/schema/fields.lock --out <dir> --write-lock
```

and commit the schema and the lock together. `--check` compares `<dir>` with fresh output and fails when anything is stale. `--errors-page docs/errors.md` takes the place of `--out <dir>`: it writes only the errors page, and with `--check` fails when the committed page is stale.

## Generated names

A type `Item` is message `Item`; call `get` makes `GetRequest`/`GetReply`; event `renamed` makes `RenamedEvent`; remote `typing` makes `TypingRemote` (and `TypingRemoteReply` for a function); node `Board` makes `BoardNode` and `BoardView`; error `missing` with fields makes `MissingDetails`. Two of these may not collide. None of them, and no enum, may take the service's own name (the Protobuf service uses it), and no enum value may be named `unspecified` (the generated value 0).

Other generated names must be unique too, so the generator refuses a schema where two of these collide: the PascalCase names of a service's calls and events (members of its Luau table); the TS client members of a service (`transport`, `constructor`, each call in lowerCamelCase, `on<Event>` for replicated events, `invoke<Remote>`, `fire<Remote>`, `listen<Remote>`); the registry statics `<KEY>_<CALL>`, `<KEY>_EVENT_<EVENT>`, `<KEY>_REMOTE_<REMOTE>` and `<KEY>_NODE_<NODE>` across all services; and the flat Luau type names `<Service><Name>` across all services, a hook point's `<Service><Key>Verdict` among them.
