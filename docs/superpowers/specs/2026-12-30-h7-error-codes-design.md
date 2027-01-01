# H7 error codes and classification: design

Date: 30 December 2026. Status: draft for review.
Based on the owner's request of 30 December 2026 ("proper error codes and classification, repo wide, affecting core, plugins and everything else"), an inventory of `staging` at `41dd3d938`, and a recheck against `staging` at `434ea4955` (after PRs #1868, #1870 and #1873 merged).
Builds on `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` (the contract spec, merged in PR #1870, cited here as "contract"). This spec does not change any contract decision. It widens contract 8.9 (E10) and replaces plan (d) task D4. Appendix A lists every place it extends the contract.

Plan: `docs/superpowers/plans/2026-12-30-error-codes.md`.

## 1. Goal

H7 already has coded errors: every failure is meant to carry a code, a message, a cause and a next step. In practice the codes live in six places, in two namespaces, with no class. Clients guess what a code means from its spelling. Plugins match codes by string and one plugin makes up an `h7/` code of its own. Nobody can look a code up.

This spec makes one registry of every code H7 can show, gives every code a classification, sends one error envelope over the wire, lets clients render by class, and gives people `h7 explain` and a generated reference page. Plugins get the same system in their own namespace.

### 1.1 Problems this fixes

| Symptom | Cause today |
|---|---|
| The TUI shows a manifest conflict as "bad request"; a missing code shows as "not found" | Both clients classify by suffix (`_not_found`, `_unknown`, `_missing`, `_invalid`) in a hand-copied `codeFor` (`clients/tui/src/connection/sdk/errors.ts`, `clients/desktop/src/connection/sdk/errors.ts`) |
| A rule matches `h7/warden_*`, but no Warden code starts with `warden_` | Hand rules, no registry to check them against |
| `h7/client_unpaired` is matched in the SDK and both clients but raised nowhere | No lint on clients |
| The `worktrees` plugin returns `{ code = "h7/git_failed" }` of its own making | Plugins may forge core codes |
| `h7/config_invalid`, `h7/dep_missing` and five more have two different texts | Two catalogs: `h7_errors::BUILTIN` and `core_errors.toml` |
| `h7::gen::io` and `h7::services::bad_payload` look nothing like `h7/...` | A second namespace (miette paths) |
| `sdk/ts/src/gen/errors.ts` is generated and read by no one | Clients keep their own tables |
| `h7 explain` does not exist; `docs/errors.md` does not exist | Contract E10, plan (d) D4 |
| Every failed `h7-server` run exits 1, usage errors included; `h7 update` and `h7 plugin` exit 1, or 2 for usage, or 130 on Ctrl+C (`h7 update`); the `h7` launcher's own failures exit 1 with plain text | No class to map to an exit status |

### 1.2 Success criteria

| Measure | Today | After |
|---|---|---|
| Places that define core codes | 6, plus a second namespace | 1: `server/services/schema/` |
| Codes with a class | 0 | every code; CI fails on one without |
| Client code that classifies by spelling | 2 copies of `codeFor`, 6 hand sets | 0 |
| Codes used but not declared, or forged | at least 3 (`h7/client_unpaired` declared nowhere, `h7/conflict` used outside manifests, `h7/git_failed` forged by a plugin although `git.toml` declares it) | 0 |
| `"h7/..."` literals in Rust crate code | 423 | 0 outside generated files, the generator's own errors (7.3) and tests |
| A code a person can look up | none | every core and plugin code, offline, with `h7 explain` |
| Exit status of a failed CLI run | 1 | one per class; 130 when interrupted (section 16) |

## 2. Non-goals

- No change to `h7_errors::H7Error`'s rendered form (`message: code`, `cause:`, `next:`). The class adds data, not lines.
- No change to how the Warden decides. Only how its refusals are described.
- No new error transport. Errors keep riding `ServiceError` and the carriers that exist; this spec adds one optional field to each.
- No error codes for CI scripts. `devtools/registry/gates.py` prints review reasons for pull requests (`codeowners: ...`). Those are messages to maintainers, not codes a person or a client sees. They stay as they are.
- No desktop app code. `clients/desktop` belongs to Bressie10. Its part goes into the contract's desktop proposal PR (contract 9.4) as one more section.
- No localisation. Titles and templates stay English.

## 3. Principles

1. **One registry.** Every core code is declared once, in the schema. Every plugin code is declared once, in its `plugin.toml`. Every table, constant, type, page and lint is generated from those.
2. **A code names a cause, not a place.** `h7/git_not_repo` says what is wrong. Where it happened goes in the message and the fields.
3. **Every code is classified.** Class, severity, fixer, retry and show are data on the code. Code that acts on an error reads the class. Only flow control may match one code, and only through a generated constant.
4. **Codes are stable.** A code is never reused for another meaning. A rename keeps the old name as an alias for one release line. A removed code stays known to `h7 explain`.
5. **Namespaced by owner.** `h7/` is H7's. `<plugin>/` is that plugin's. Nobody raises another owner's code; passing one through unchanged is fine.
6. **Loud once, to whoever can fix it.** The fixer decides who hears about it; the `once` key decides how often (contract principle 8, extended in 11).
7. **Safe by default.** `show` decides what text may reach a window. Redaction always runs first.

## 4. What exists today

### 4.1 Where codes are made

| Place | What | Count | Notes |
|---|---|---|---|
| `server/errors/src/registry.rs` `BUILTIN` | hand list of `ErrorSpec { code, title, next, doc }` | 210 | grouped by crate; `devtools/lints` checks core literals against it |
| `server/services/gen/src/ir.rs` `BUILTIN_ERRORS` | `(code, message, next)` the generated runtime raises | 6 | a second text for `h7/internal` ("the server failed") |
| `server/services/schema/*.toml` `[errors.<name>]` | typed errors per service, with `fields` | 76 | generated into a `thiserror` enum per service, `ERRORS`, TS `ERRORS` |
| `server/plugins/host/src/manifest/core_errors.toml` | `level`, `message`, `help` for plugin problems | 45 | 7 overlap `BUILTIN` with other words; 38 exist only here |
| `sdk/ts/src/errors.ts` `SDK_ERRORS` | the SDK's own `h7/sdk_*` | 15 | not known to the server, `h7 explain` or docs |
| Clients (`clients/tui`, `clients/desktop`) | `h7/tui_unbound`, `h7/desktop_unbound`, `h7/tui_no_address_of`, `h7/desktop_no_address_of` | 4 | hand constants, one meaning per pair |
| `server/services/gen/src/error.rs`, `server/services/api/src/json.rs` | miette `h7::gen::*` (7), `h7::services::*` (3) | 10 | the second namespace |
| `packaging/h7pkg/core.py` | `h7/txn_recovered` written as text | 1 | also in `core_errors.toml` |
| Plugin manifests `[errors.<code>]` | `<plugin>/<code>` with `level`, `message`, `help` | 0 in the repo | the 0.5 form; `h7:Error` is typed in `Global.d.luau` but not built in the 0.6 runtime |
| `docs/plugins/**/*.md`, `devtools/docs/types/h7*.d.luau` | 0.5 API codes (`h7/git_denied`, `h7/fs_denied`, `h7/model_invalid`, `h7/store_off` and 25 more) | 29 | not raised by 0.6; contract plan (c) rewrites these docs; retired at 0.6.0 (Appendix B, last table) |

In total: 339 distinct codes in the five catalogs, 5 more in client code (4 hand constants and 1 code that is matched but never raised), and 10 in the second namespace. That is 354 live codes, each classified in Appendix B. The 29 0.5 API codes that only the docs and the 0.5 Luau types name are listed in Appendix B as retired at 0.6.0, so `h7 explain` answers people who come from 0.5. Appendix B therefore names 383 codes.

### 4.2 Where codes cross the wire

| Carrier | Schema | Fields today |
|---|---|---|
| Call and stream errors | `h7.svc.common.ServiceError` (written by `emit/proto.rs`) | `code`, `message`, `next`, `cause`, `details` |
| Refusal on the attach stream | `gateway.Failure` | `code`, `message`, `next`, `retry_after_ms` |
| Busy details | `gateway.Busy` | `retry_after_ms` |
| Server notice event | `tree` `events.notice` | `id`, `level`, `code`, `message`, `next` |
| Notice node | `tree` `nodes.Notice` | `level`, `code`, `message`, `next`, `at_ms` |
| Notices service | `notices.Notice`, `notices.raise` | `level`, `code`, `message`, `next` (code is `area/snake_case`) |
| Thread notice | `thread` `events.notice` | `level`, `code?`, `text`, `cause?`, `next?` |
| Plugin state | `plugins.PluginInfo`, `nodes.Plugin`, `events.stopped` | `code`, `message`, `next` or `cause` |
| Intents (contract 5.2) | `intents.Reply` | `code?` |
| Plugin refusal rows (contract 8.1) | `plugins.Refusal` | `code` |

Every carrier repeats `code`, `message`, `next` with its own spelling of the level. None carries a class.

### 4.3 How code is matched today

- **Clients.** `codeFor` in both clients maps codes to the TUI's `ServerError` kinds with exact matches and suffix rules (4.1 table). `FATAL_CODES` (`sdk/ts/src/wire/dialer.ts`), `ATTACH_FATAL` (`sdk/ts/src/client/client.ts`), `NOT_PAIRED` (two clients), `STOPPED` and `LINK_CLOSED` (TUI) are hand sets. Flow control matches `h7/thread_queue_changed`, `h7/command_threads_busy` and `h7/command_unknown` (the last goes away with contract 5.2).
- **Plugins.** `discord` and `notifications` compare `err.code == "h7/threads_bad_position"`; `worktrees` compares `h7/git_not_repo` and makes `h7/git_failed`; `git` keeps the last `err.code` per folder only to log each new failure once (`failedWith`), and does not retry.
- **Server.** `server/commands/src/log.rs` matches `h7/tool_not_granted`; the kernel keeps its own `next_step` table (`server/kernel/src/notice.rs`); PR #1868 (merged) added a `fix_for(tool, code)` table in `server/plugins/host/src/audit.rs`, and resets a plugin's refusal counts when the plugin is revived (`/plugin reload`, `/plugin log`, a consent change).
- **Retry.** Retry decisions live in code: `retry_after` on kernel, gateway and backend errors; the SDK's backoff; none of it reads a shared fact.

## 5. Naming

### 5.1 The form

A code is `<owner>/<name>`.

- `owner` is `h7` for H7's own codes, or a plugin's name, exactly as written, for that plugin's codes (`git/no_repo`, `git-sync/no_remote`). Plugin names are already lower-case letters, digits and dashes; `h7` is a reserved plugin name. Today two rules disagree: the runtime's `valid_code` (`server/plugins/runtime/src/tasks.rs`) allows dashes in the owner, while the notices service (`server/services/impl/notices/src/lib.rs`, `valid_code` and `plugin_area`) forbids them and maps `git-sync` to `git_sync/...`. This spec picks the plugin name with dashes. E-11 changes the notices service to match; through 0.6.x it still accepts the underscore form from a plugin whose name has dashes and rewrites it to the dash form (18.2).
- `name` is a lower-case letter, then lower-case letters, digits and single underscores, not ending in one. Owner, slash and name together are at most 64 bytes. This is today's `h7_errors::Code` rule, widened to any owner.
- There is no third segment. Areas (5.2) are data, not part of the path, so every existing `h7/<name>` stays valid and `"h7/wire/v1"`-style paths are never codes.

The second namespace ends. `h7::gen::*` becomes `h7/gen_*` and `h7::services::*` becomes `h7/codec_*` (Appendix B). Their error types implement `Coded` with generated constants; their `#[diagnostic(code(...))]` attributes go.

### 5.2 Areas

Every core code belongs to one area. An area has a name, a prefix, a doc line and the folder that owns it. A service in the schema is an area of its own, with the prefix `<key>_`, and takes its doc and owner from the service. Other areas are declared in `server/services/schema/errors/<area>.toml` (7.1). Five areas below share a name with a service key (`config`, `prompt`, `tree`, `thread`, `plugin`), as do the service areas themselves (`gateway`, `git`, ...): they are that service's area, so their area files, where they have one, carry no `[area]` table.

| Area | Prefix | Owner |
|---|---|---|
| `core` | none (a closed list) | the service runtime, every call |
| `config`, `isolation` | `config_`, `isolation_` | `server/config` |
| `server` | `server_` | `server/h7-server`, `server/trace` (so `h7/trace_setup` is in `server`; there is no `trace` area) |
| `prompt` | `prompt_` | the `prompt` service's area; its three codes are declared in `gateway.toml` with `area = "prompt"` |
| `backend` | `backend_` | `server/backends/*` |
| `warden`, `identity`, `vault` | `grant_`, `identity_`, `vault_` | `server/warden`, `server/identity` |
| `store`, `tree`, `wire`, `kernel` (`actor_`), `placement` | as named | their crates |
| `thread` | `thread_` | `server/threads` |
| `plugin`, `manifest`, `check` | `plugin_`, `manifest_`, `check_` | `server/plugins/*`, `plugin check` |
| `registry` | `registry_` | plugin registry and signatures |
| each service key (`git`, `files`, `gateway`, ...) | `<key>_` | `server/services/schema/<key>.toml` |
| `sdk`, `client` | `sdk_`, `client_` | `sdk/ts`, `clients/*` (the TUI and its `h7` launcher) |
| `gen`, `codec` | `gen_`, `codec_` | the generator, `h7-services-api` JSON |
| `update`, `pkg` | `update_`, `pkg_` | `packaging/h7up`, `packaging/h7pkg` |

`core` holds only codes that any call can end in: `h7/internal`, `h7/bad_argument`, `h7/bad_request`, `h7/busy`, `h7/denied`, `h7/unknown_method`, `h7/unavailable`, `h7/cancelled`, and the contract's `h7/unsupported` and `h7/parked`. Adding to `core` is a spec change.

### 5.3 The prefix rule and grandfathered names

A new code's name must start with its area's prefix. Existing names that do not (for example `h7/tool_not_granted` in `warden`, `h7/approval_denied` in `thread`) keep their names: renaming dozens of codes that clients and plugins already match would cost more than it gives. The generator tells new from old with `errors.lock` (7.4). A code in the lock is grandfathered; a code not in it must follow the prefix rule.

Renames are only for names that are wrong, not just untidy (Appendix B lists 69):

- one-word names that read as an area or a concept: `h7/docs`, `h7/types`, `h7/style`, `h7/lint`, `h7/layout`, `h7/json`, `h7/conflict`, `h7/limited`, `h7/signature`, `h7/overrun`, `h7/faulted`;
- plugin-load and `plugin check` problems with generic names (`h7/dep_missing`, `h7/scope_denied`, `h7/setting_invalid`, ...), which move to `plugin_`, `manifest_` and `check_`;
- one meaning with two names (`h7/tui_unbound` and `h7/desktop_unbound` become `h7/client_unbound`);
- the second namespace.

## 6. Classification

### 6.1 The fields

Every code carries these. The "Core" column is what the generator requires of a code in the schema. The "Plugin" column is what the plugin host and `plugin check` require of a code in a `plugin.toml` (8.1), where some keys have defaults. The generator and the host refuse a code without its required keys.

| Field | Values | Core | Plugin | Meaning |
|---|---|---|---|---|
| `class` | 12 classes (6.2) | required | required | What kind of failure it is. Decides how clients present it and the exit status. |
| `severity` | `info`, `warn`, `error`, `fatal` | required | required; never `fatal` (6.7 rule 8) | How bad. `fatal` means the process or session cannot go on. |
| `fixer` | `person`, `author`, `h7`, `none` | required | default `author`; never `h7` | Who can fix it: the person using H7, a plugin's author, H7's maintainers, or nobody because it heals itself. `author` means the author of the plugin that sent the request or raised the error (6.4). |
| `retry` | `no`, `yes`, `auto` | required | default `no`; `auto` is read as `yes` (21, risk 6) | `yes`: the same request may succeed later unchanged (after `retry_after_ms` when set). `auto`: H7 already retries; a client must not add its own retry. `no`: retrying the same request fails again. |
| `show` | `message`, `title`, `log` | default `message` | default `message` | What may reach a window (6.6). |
| `title` | text | required | required | A short, fixed line. Always safe to show. |
| `message` | template | required for service codes; empty for raise-site text | required | The text with `{field}` holes. Core codes outside services keep their raise-site text (`H7Error::new(code, text)`). |
| `next` | template | required unless `fixer` is `none` or `author` | same | What the person can do now. 11.1 gives the default for `author`. |
| `fix` | template | required when `fixer = "author"` | same | What the fixer must change (the scope to add, the key to fix). Shown in the plugin log, `/plugin` and `h7 explain`, not in the person's notice. |
| `doc` | text | required | optional; `h7 explain` falls back to the title | The longer explanation for the reference page. |
| `fields` | names (core: typed, as service fields are today) | required for every hole | required for every hole | The values the raise site passes. Core service codes keep their typed `fields`; plugin codes list names only (8.1). |
| `once` | list of field names | optional | optional | The fields that make two occurrences the same problem (11.2). |
| `caller_fault` | `true` or absent | optional | not allowed | The request itself was wrong, so the fixer is whoever sent it (6.4). |
| `link` | `fatal`, `unpaired`, `attach` | optional | not allowed | How the SDK's link and attach loops treat the code (6.5). |
| `since` | version | default: the version the code first appears in `errors.lock` | optional | |
| `replaces` | list of codes | optional | optional | Old names this code takes over (15). |
| `deprecated` | version | optional | optional | The release that removes it (15). |

### 6.2 Classes

| Class | Meaning | Typical fixer | Exit | Client action |
|---|---|---|---|---|
| `input` | The request is wrong: a bad argument, an unknown name, the wrong words for a command. | `person`; whoever sent the request for a `caller_fault` code (6.4) | 2 | none; show `next` |
| `grant` | A grant, scope, consent, approval or pairing says no. | `person` | 4 | "Permissions": open the `plugins` view for a plugin's grant, else show `next` |
| `config` | H7's own settings or files (`config.toml`, `backend.toml`, a setting value) are wrong. | `person` | 3 | "Settings": open the `settings` view |
| `setup` | The machine or the install lacks something: a program, a key file, a newer version, disk access. | `person` | 5 | none; show `next` |
| `network` | A link, TLS, a remote host or the network failed. | `none` | 6 | "Try again" |
| `backend` | An agent CLI or model API failed, refused, or sent something H7 cannot read. | `person` | 7 | "Backends": open the `backend` picker |
| `plugin` | A plugin's code or manifest is wrong. | `author` | 8 | "Plugin log": open the `log` view for that plugin |
| `state` | The target is not in a state that allows this: missing, closed, taken, changed since read. | `person` | 9 | none; a client that holds a stale copy refreshes it |
| `limit` | A cap was hit: a budget, quota, size, queue or plan limit. | `person` | 10 | "Try again" when `retry = "yes"` |
| `transient` | Busy, a timeout, a restart in progress. | `none` | 11 | wait and retry when `auto`; "Try again" when `yes` |
| `h7` | A bug in H7: a state H7 should never reach, data H7 wrote that is damaged, a broken internal contract. | `h7` | 1 | "Report": shows `h7 bug` |
| `info` | Not a failure. H7 tells the person something happened (an import finished, a turn stopped). | `none` | 0 | none |

The owner's list (user input, permission or grant, config, network, backend or agent CLI, plugin bug, H7 bug, transient) maps one to one onto `input`, `grant`, `config`, `network`, `backend`, `plugin`, `h7`, `transient`. Four more are needed to classify the 354 codes honestly: `setup` (the person must install or repair something outside H7), `state` (nothing is broken; the world moved), `limit` (a cap, often with a reset time) and `info` (not an error at all).

Client actions use the contract's view kinds (contract 5.2: `settings`, `plugins`, `log`, `picker`), so a client opens them with the intents it already has.

### 6.3 Severity and tone

| Severity | Intent tone (contract 5.2) | Plugin log level | server.log level |
|---|---|---|---|
| `info` | `normal` | info | INFO |
| `warn` | `warn` | warn | WARN |
| `error` | `error` | error | ERROR |
| `fatal` | `error` | error | ERROR, then the process or session ends |

`Severity` lives only in `Problem` (9.1), in `ErrorSpec` and in plugin manifests. It does not replace any carrier's level. `Notice.tone` stays `thread.Level` (`info`, `warn`, `error`), as contract 6.1 types it; the server fills it from severity with this table (`fatal` becomes `error`). The legacy `level` strings stay as they are until they retire at 0.7 (9.3). Inside the plugin host, the manifest's own `Level` enum becomes `h7_errors::Severity` (7.5); that is not a wire change.

### 6.4 Fixer

`fixer` decides who hears about a problem (11.1). It is a default. Two rules change it at run time, both applied by the server (9.4) before the problem leaves:

1. **A caller's fault is the caller's to fix.** A code with `caller_fault = true` says the request itself was wrong. Its fixer becomes whoever sent the request: `author` when the caller is a plugin, `h7` when the caller is a client (the TUI, the desktop or the SDK, which are H7's), and `person` when the person typed it (a command line or a `/command`). Only these codes set `caller_fault`: `h7/bad_argument`, `h7/bad_request`, `h7/unknown_method`, `h7/unknown_event`, `h7/tool_not_granted`, `h7/bad_tool_name`, `h7/bad_workspace_handle`, `h7/bad_workspace_subdir`, `h7/wire_text_frame`, `h7/codec_unknown_message`, `h7/codec_bad_payload`, `h7/notices_bad_notice`, `h7/notify_bad_urgency`, `h7/storage_no_owner`, `h7/storage_bad_key` and `h7/tools_bad_tool`. Codes the person decides or can fix stay with the person even when a plugin's call ends in them: `h7/consent_needed`, `h7/approval_denied`, `h7/plugin_declined`, `h7/no_workspace`, `h7/path_outside_workspace`, `h7/read_only`, `h7/git_not_repo` and every other code without the flag. `h7/denied` has no flag, because most denials are the person's choice; a raise site that denies because the caller lacks a scope raises `h7/tool_not_granted` instead (E-8 moves any that do not).
2. **`author` needs a plugin.** `fixer = "author"` applies only when the problem's `from` is `plugin:<name>` or the caller is a plugin. Anywhere else the server turns it into `h7`, because a client's bug is H7's bug. So 11.1's default next ("update {plugin}, or tell its author") always has a plugin to name.

The host does not rewrite `state`, `limit` or `transient` codes.

### 6.5 Retry

`retry` is a promise about the same request. `retry_after_ms` in the envelope (9.2) says when. A client honours it like this:

- `auto`: do nothing; H7 retries (the kernel's busy hold, the gateway's reattach, the backend runtime's restart). The SDK's own reconnect loop is the client-side `auto` for `sdk` and `wire` codes.
- `yes`: offer "Try again". The SDK retries on its own only for calls it made itself (renewals, subscriptions), at most 3 times with doubling waits, starting at `retry_after_ms` or 1 s.
- `no`: never retry the same request.

`FATAL_CODES` (`sdk/ts/src/wire/dialer.ts`), `ATTACH_FATAL` (`sdk/ts/src/client/client.ts`) and `NOT_PAIRED` (`clients/tui/src/connection/sdk/identity.ts`) become generated from the `link` key, not from class or area. A derived rule would change behaviour: it would drop `h7/denied` from `ATTACH_FATAL` (so a denied attach would redial forever), end the link on a corrupt frame that today redials, and send "this key was just paired, run h7 stop" for refusals that have nothing to do with pairing. `link` takes three values:

- `fatal`: no redial with the same key and version gets better. In `FATAL_CODES` and `ATTACH_FATAL`.
- `unpaired`: the server refused a key it has not paired. In `FATAL_CODES`, `ATTACH_FATAL` and `NOT_PAIRED`.
- `attach`: no attach retry gets better, but the link itself may stay. In `ATTACH_FATAL` only.

The generated sets are exactly today's hand sets, less `h7/client_unpaired` (raised nowhere, 10.2). Nothing is added:

| Code | `link` | `FATAL_CODES` | `ATTACH_FATAL` | `NOT_PAIRED` |
|---|---|---|---|---|
| `h7/wire_not_admitted` | unpaired | yes | yes | yes |
| `h7/sdk_refused` | unpaired | yes | yes | yes |
| `h7/wire_refused` | fatal | yes | yes | |
| `h7/wire_version` | fatal | yes | yes | |
| `h7/wire_feature_missing` | fatal | yes | yes | |
| `h7/wire_bad_key` | fatal | yes | yes | |
| `h7/wire_bad_proof` | fatal | yes | yes | |
| `h7/wire_peer_key` | fatal | yes | yes | |
| `h7/sdk_wrong_server` | fatal | yes | yes | |
| `h7/sdk_node_key` | fatal | yes | yes | |
| `h7/denied` | attach | | yes | |

A code with `link` set needs `retry = "no"` (6.7 rule 9). Adding a code to a set is a change to its `link` key, reviewed like any other class change (15).

### 6.6 Show

Redaction runs before any of this: every known vault value and every `registry::SECRET_FIELDS` field become `[secret]` (contract 8.2).

| `show` | Sent to a window | Kept in full in |
|---|---|---|
| `message` | the filled message | |
| `title` | the title as the message; `next` as declared | server.log, the plugin log, `/log`, `h7 debug` |
| `log` | never as a notice or intent; a call that fails with it answers with the title | server.log |

`title` is for messages built from text H7 does not control and cannot vet: a Luau error string (`h7/plugin_task_failed`), raw internal detail (`h7/internal`, `h7/store_*` corruption), a peer's words. `log` is for codes that only matter inside the server (`h7/gateway_client_gone`, `h7/keeper_lagging`, `h7/wire_spoofed`).

The server applies `show` before a problem leaves for a window, so a client cannot show what it was never sent. This covers the legacy fields too (9.2, 9.3): the server fills `ServiceError.message`, `Failure.message`, `Notice.message`, a thread notice's `text` and the other old text fields after `show` is applied, so with `show = "title"` the legacy message is the title, and with `show = "log"` no notice or intent is sent at all and a call's reply carries the title. Older clients and the desktop, which read only the legacy fields, see no more than new clients do.

### 6.7 Rules the generator and `plugin check` enforce

One rule set, `h7_errors::rules`, used by the generator for core codes and by the plugin host for plugin codes:

1. `class = "h7"` needs `fixer = "h7"`, and only core codes may use it.
2. `class = "transient"` needs `fixer = "none"` and `retry` `yes` or `auto`.
3. `class = "info"` needs `severity` `info` or `warn` and `retry = "no"`.
4. `severity = "fatal"` needs `retry = "no"`.
5. `fixer = "author"` needs a `fix`, and a class other than `h7`, `network` or `backend`.
6. Every `{hole}` in `message`, `next` and `fix` names a declared field, and every name in `once` is a field. A plugin code declares its fields by name (`fields = ["folder"]`, 8.1). Core codes outside services may use the holes the raise site fills (`{plugin}`, `{tool}`, `{name}`); the generator lists them per area.
7. `show = "log"` codes have `severity` `info`, `warn` or `error`, never `fatal`.
8. A plugin code may not use `fixer = "h7"`, `severity = "fatal"`, `caller_fault` or `link`. Only H7 may end a session or the process.
9. `link` is set only on codes of the `wire`, `sdk` and `core` areas, and needs `retry = "no"`.
10. `caller_fault = true` needs class `input` or `grant`.

## 7. The registry

### 7.1 Where codes are declared

The schema folder is the source. There are two kinds of files:

- **Service files** (`server/services/schema/<key>.toml`) keep their `[errors.<name>]` tables, which may carry typed `fields`. The area is the service key unless an entry sets `area = "<name>"`. Exactly these entries set it: `gateway.toml`'s `prompt_answered`, `prompt_expired` and `prompt_unknown` (`area = "prompt"`); `plugins.toml`'s `plugin_unknown`, `plugin_install`, `consent_needed`, `plugin_declined` and `plugin_incompatible` (`area = "plugin"`); and `threads.toml`'s `threads_not_found`, `threads_bad_cwd` and `threads_bad_position` (`area = "thread"`). Their names are in the lock, so the prefix rule does not apply to them (5.3).
- **Area files** (`server/services/schema/errors/<area>.toml`) hold the codes that belong to no service. An area file starts with an `[area]` table, unless it adds codes to a service's area, in which case it has none. The full list, matching 5.2: with `[area]`, `core`, `isolation`, `server`, `backend`, `warden`, `identity`, `vault`, `store`, `wire`, `kernel`, `placement`, `manifest`, `check`, `registry`, `sdk`, `client`, `gen`, `codec`, `update` and `pkg`; without `[area]` (a service's area), `config`, `gateway`, `tree`, `thread` and `plugin`. The `prompt` area needs no file: the `prompt` service defines it and its codes live in `gateway.toml`.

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

[errors.wire_version]
title = "No common ProtoWire version"
next = "run a client and server of the same H7 version (h7 update)"
doc = "The two sides of a link speak no protocol version in common, so the link is refused."
class = "setup"
severity = "error"
fixer = "person"
retry = "no"
```

A service file entry adds the same keys to what it has today:

```toml
[errors.git_not_repo]
title = "Not a git repository"
doc = "The folder is not in a repository."
message = "{folder} is not in a git repository"
next = "pick a folder inside a repository"
fields = { folder = { n = 1, type = "string" } }
class = "input"
severity = "error"
fixer = "person"
retry = "no"
```

The generator's loader (`server/services/gen/src/load.rs`) reads `errors/` as it will read `local/` (contract 7.1). Area files define no service, so the wire emitters already skip them. Whichever of contract plan (c) C1 and this plan's E-1 lands second rebases on the other's loader change.

### 7.2 Schema keys

`schema.json` and the schema README gain the keys of 6.1 on `[errors.<name>]` and the `[area]` table (`name`, `prefix`, `doc`, `owner`). `level` and `help` are never schema keys; they exist only in 0.5 plugin manifests.

### 7.3 What is generated

| Output | Path | Readers |
|---|---|---|
| Rust specs, constants and name tables | `server/errors/src/gen/specs.rs`, `server/errors/src/gen/codes.rs` (committed) | `h7_errors::BUILTIN` becomes the generated list of every core code, service codes included; `RENAMED` and `RETIRED` (below); every crate uses `h7_errors::codes::WIRE_BUSY` and so on |
| Per-service typed errors | `h7-services-api` (as today) | services; their `code()` uses the constants |
| TS table and constants | `sdk/ts/src/gen/errors.ts` | `@h7/client`: `CODES` (every field of 6.1), `RENAMED`, `RETIRED`, `Codes.WIRE_BUSY`, `type ErrorCode`, `type ErrorClass` |
| JSON | `server/services/schema/gen/errors.json` (committed, beside contract 7.2's `grants.json`) | `devtools` lints, `gates.py`, `plugin check`; holds `codes`, `renamed` and `retired` |
| Python | `packaging/h7up/codes.py`, `packaging/h7pkg/codes.py` (committed; the two ship apart, so each gets a copy; `--check` fails when they differ) | `h7 update`, `h7 plugin` |
| Luau types | `devtools/docs/types/services/Errors.d.luau` (committed, beside contract 7.2's service types) | plugin authors, `luau-analyze`: `type ErrorCode`, `type ErrorClass` |
| Reference page | `docs/errors.md` (13) | people |
| The lock | `server/services/schema/errors.lock` (7.4) | the generator |

`server/plugins/runtime/types/Core.d.luau` is hand-kept, not generated. E-11 widens its `H7Error` (8.2) in the same change that makes the runtime fill the new fields, so the type never promises a field the runtime does not set.

**One home for every core code.** Today `server/services/api/build.rs` writes `error_specs.rs` (`SPECS`, the service codes) and `server/h7-server/src/boot.rs` installs `Registry::from_parts(&[BUILTIN, SPECS])`. After E-2, `gen/specs.rs`'s `BUILTIN` holds every core code, service codes included. `error_specs.rs`, `SPECS` and `rust_registry::error_specs` are deleted, and boot installs `Registry::from_parts(&[BUILTIN])`. A code in two parts is `h7/registry_invalid`, so a test checks that no code is declared twice.

**Names that are no longer codes.** `ErrorSpec` describes live codes only. Two more generated tables carry the rest, in Rust (`specs.rs`), TS (`errors.ts`) and JSON (`errors.json`):

```rust
pub struct Renamed { pub old: &'static str, pub new: Code, pub since: &'static str, pub alias_until: &'static str }
pub struct Retired { pub code: &'static str, pub release: &'static str, pub replaced_by: Option<Code>, pub doc: &'static str }
pub static RENAMED: &[Renamed];
pub static RETIRED: &[Retired];
```

Both come from `errors.lock` (7.4). Their readers:

| Reader | `RENAMED` | `RETIRED` |
|---|---|---|
| `Registry::by_text`, `isCode`, `h7:Is` | resolve an old name while the running version is before `alias_until` | no |
| The server's legacy wire fields (9.2) | send the old name while before `alias_until` | no |
| `h7 explain`, `problems.explain`, `docs/errors.md` | always: "renamed to ... in ..." | always: "retired in ..., use ..." |
| `plugin check` (8.5), lint L7 (14) | a renamed name is a warning | a retired name is an error, except in docs that describe 0.5 |

`RENAMED` entries stay after `alias_until`, so `h7 explain` still knows the old names after 0.7.

`ErrorSpec` in `h7_errors` gains the fields of 6.1:

```rust
pub struct ErrorSpec {
    pub code: Code,
    pub area: &'static str,
    pub title: &'static str,
    pub message: &'static str,   // "" for raise-site text
    pub next: &'static str,
    pub fix: &'static str,
    pub doc: &'static str,
    pub class: Class,
    pub severity: Severity,
    pub fixer: Fixer,
    pub retry: Retry,
    pub show: Show,
    pub caller_fault: bool,
    pub link: Option<Link>,
    pub once: &'static [&'static str],
    pub fields: &'static [&'static str],
    pub since: &'static str,
    pub deprecated: Option<&'static str>,
    pub replaces: &'static [&'static str],
}
```

**Crates.** The generator must never depend on files it writes. So the plain enums (`Class`, `Severity`, `Fixer`, `Retry`, `Show`, `Link`, with `as_str` and `parse`) and the rules of 6.7 (`rules::check`) live in a new tiny crate, `h7-errors-model` (`server/errors/model`), which has no dependencies and no generated files. `h7-services-gen` depends on `h7-errors-model`, never on `h7-errors`. `h7-errors` depends on `h7-errors-model` and re-exports it, and holds the generated `gen/` files. A stale or broken `gen/specs.rs` can then stop `h7-errors` from compiling, but never the generator, so `regen` always fixes it. When `ErrorSpec` changes shape, the same change edits the struct and the emitter. To recover by hand when they are out of step: the generator still builds, so add the `regen` label to the PR (or run the generator in its CI job) and commit what it writes over `server/errors/src/gen/`. The generator's own errors (`h7/gen_*`) stay string literals in `server/services/gen/src/error.rs`; L4 exempts that one file, and a generator test checks each literal against the schema.

`h7-errors` stays at the bottom of the crate graph: no crate gains a dependency on anything above it.

**`H7Error` and `Problem`.** `H7Error` (`server/errors/src/error.rs`) holds only `code`, `message`, `next` and `source` today. It gains `fields: Vec<(&'static str, String)>` with `with_field(name, value)`, and every typed service error converts into an `H7Error` with its fields. The fields fill `fix` and are read by the once key (11.2). It also gains `spec()` (its registry entry) and `to_problem()` (9.4). `to_problem()` returns a plain Rust `h7_errors::Problem` struct with the fields of 9.1, so `h7-errors` stays free of proto types. `h7-services-api`, which already depends on `h7-errors`, converts it to and from the generated `pb::problems::Problem`.

### 7.4 `errors.lock`

`server/services/schema/errors.lock` lists every code the schema has ever declared, like `fields.lock` lists field numbers:

```toml
"h7/busy" = { since = "0.6.0" }
"h7/backend_limited" = { since = "0.6.0" }
"h7/limited" = { since = "0.6.0", renamed = "h7/backend_limited", alias_until = "0.7.0" }
"h7/net_timeout" = { since = "0.6.0", retired = "0.7.0", replaced_by = "h7/net_failed" }
"h7/git_denied" = { since = "0.5.0", retired = "0.6.0", replaced_by = "h7/tool_not_granted", doc = "0.5 Git API: the plugin lacked the git permission." }
```

A `retired` entry may carry a one-line `doc`, which `RETIRED` and `h7 explain` show. The 29 0.5 API codes of Appendix B's last table enter the lock this way in E-2.

The generator, on regen, adds new codes. With `--check` it fails when:

- a code in the lock is missing from the schema and is not marked `renamed` or `retired`;
- a new code reuses a renamed or retired name;
- a new code breaks its area's prefix rule (5.3);
- the lock on disk differs from what regen would write.

### 7.5 What is deleted

- The hand `BUILTIN` list in `server/errors/src/registry.rs` (its data moves to the schema).
- `BUILTIN_ERRORS` in `server/services/gen/src/ir.rs` (moves to `errors/core.toml`).
- `server/plugins/host/src/manifest/core_errors.toml` and `core_error()` (the host reads `h7_errors::global()`; the manifest `Level` becomes `h7_errors::Severity`).
- `SDK_ERRORS` in `sdk/ts/src/errors.ts` (generated now).
- `next_step` in `server/kernel/src/notice.rs` (the spec's `next`).
- `codeFor` in `clients/tui/src/connection/sdk/errors.ts`, and the TUI's hand sets `NOT_PAIRED`, `STOPPED`, `LINK_CLOSED` (10).
- `error_specs.rs` and `SPECS` from `h7-services-api` (`server/services/api/build.rs`, `rust_registry::error_specs`); `BUILTIN` holds the service codes (7.3).
- `plugin_area` in `server/services/impl/notices/src/lib.rs`, and its dash-to-underscore mapping (5.1).
- `devtools/lints/tests/it/codes_registered.rs` and `codes_unique.rs` (replaced by L4 in 14).

A CI test fails if `core_errors.toml`, `SDK_ERRORS` or a hand `BUILTIN` entry comes back.

## 8. Plugin codes

### 8.1 Declaring them

A plugin declares its codes in `plugin.toml`. API 3 (contract 7.7, `schema = 4`) uses the core keys:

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
| `title`, `message`, `class`, `severity` | yes | `severity` is never `fatal` (6.7 rule 8) |
| `fields` | yes, when `message`, `next`, `fix` or `once` names a field | names only; the plugin passes values in `vars` |
| `next` | yes, unless `fixer` is `none` or `author` | the default for `author` is in 11.1 |
| `fixer` | no (`author`) | `person`, `author` or `none` |
| `retry` | no (`no`) | `auto` is read as `yes` |
| `show`, `fix`, `doc`, `once`, `replaces`, `deprecated` | no | `fix` is required when `fixer = "author"` |

`caller_fault` and `link` are not plugin keys (6.7 rule 8).

The code is `<plugin>/<name>`. `{name}` holes are filled from the `vars` the plugin passes. Rule 6 of 6.7 checks holes against `fields` at load; at run time a field missing from `vars` renders as `?` and the plugin log notes it once. The same rules (6.7) apply, checked by the host at load and by `plugin check`.

`h7-server plugin migrate` (contract 7.7) rewrites the API 2 form: `level` becomes `severity`, `help` becomes both `next` and `fix`, the holes in `message` become `fields`, and it adds `class = "plugin"`, `fixer = "author"`, `retry = "no"` and `title` (the first sentence of `message`), which is valid and safe. The migrate report lists each code so the author can pick a better class.

### 8.2 The Luau API

`Core.d.luau` and `Global.d.luau` (both hand-kept) change in E-11, together with the runtime that fills the new fields:

```luau
export type ErrorClass = "input" | "grant" | "config" | "setup" | "network" | "backend"
    | "plugin" | "state" | "limit" | "transient" | "h7" | "info"

export type H7Error = {
    code: string,          -- "h7/<name>" or "<plugin>/<name>"
    message: string,
    next: string?,
    fix: string?,
    class: ErrorClass,
    severity: "info" | "warn" | "error" | "fatal",
    fixer: "person" | "author" | "h7" | "none",
    retry: "no" | "yes" | "auto",
    retryAfterMs: number?,
    vars: { [string]: any }?,
}

declare extern type H7 with
    --- A new error of this plugin's own code ("no_repo" or "git/no_repo"), filled from vars.
    function Error(self, code: string, vars: { [string]: any }?): H7Error
    --- True when err has this code, or a code that replaced it.
    function Is(self, err: any, code: string): boolean
end
```

- `error(h7:Error("no_repo", { folder = f }))` raises it. A handler that raises it answers its caller with that problem (contract 5.4: `inv:Fail` accepts an `H7Error` as well as text).
- `h7:Is(err, "h7/git_not_repo")` replaces `err.code == "h7/git_not_repo"`. It follows renames, so a plugin keeps working when a code it matches is renamed.
- For a renamed code, `err.code` carries the old name until the code's `alias_until`, like the legacy wire `code` (9.2), so `err.code == "h7/conflict"` keeps working through 0.6.x. `h7:Is` accepts either name.
- Code that acts on a kind of failure reads the class: `if err.retry == "yes" then ... end`, `if err.class == "state" then refresh() end`.
- `Notices:Raise(err)` takes an `H7Error`; level, code, message and next come from it (9.3). The four-argument form stays for API 3 plugins through 0.6.x and is checked against the manifest.
- `Log:Error(err)` (contract 8.2) writes the code, message and `fix`.

### 8.3 Owner rules at run time

- **No forging.** The runtime keeps a weak set of the error tables it made (from failed calls, `h7:Error`, and errors passed from another plugin's export). A raised table whose `code` is another owner's (`h7/...` or `<other>/...`) and that is not in that set is replaced by `h7/plugin_code_foreign` (class `plugin`, fixer `author`); the plugin log keeps the original table. Passing an error through unchanged is always fine.
- **Undeclared code.** `h7:Error("x")` for a code the manifest does not declare returns `<plugin>/x` with class `plugin`, severity `error`, fixer `author`, and raises `h7/plugin_code_undeclared` once per plugin, code and version.
- **Uncoded errors.** A string or a table without a valid code becomes `h7/plugin_task_failed` (class `plugin`, fixer `author`, `show = "title"`), as `failure_of` in `server/plugins/runtime/src/tasks.rs` does today, now classified.

### 8.4 The code layer for plugins

The plugin host keeps a second layer over `h7_errors::global()`: a map from `<plugin>/<name>` to its spec, filled when a plugin loads and cleared when it is removed. Lookups for `h7/` go to the core registry; others go to the layer. `problems.explain` and `h7 explain` read both.

### 8.5 Checks

`plugin check` (contract 7.3 adds static passes; these join them):

| Check | Code | Level |
|---|---|---|
| Every `[errors.*]` entry has the required keys and passes 6.7 | `h7/manifest_invalid` with the key path | error |
| `h7:Error("lit")` names a declared code | `h7/check_code_undeclared` | error |
| `h7:Is(err, "lit")` and `err.code == "lit"` name a known code: an `h7/` code in `errors.json`, one of the plugin's own, or one a declared dependency declares | `h7/check_code_unknown` | error |
| The literal names a renamed code | `h7/check_code_renamed`, naming the new code | warn |
| A table literal sets `code = "h7/..."` or another owner's code | `h7/check_code_foreign` | error |
| A declared code is never raised in the source | `h7/check_code_unused` | warn |

`devtools/registry/gates.py` reads the manifest of each published version. A code removed since the previous version without a `replaces` in the new one needs a major version bump, like a removed export. `devtools/registry/build_index.py` writes each plugin's codes into `marketplace.json`, so the registry site lists them on the plugin's page and `h7 explain` can answer for a plugin that is not installed.

## 9. One envelope

### 9.1 `problems.toml`

A new schema file, service `Problems`, key `problems`, version `1.0.0`, capability `problems.v1`. It owns the envelope type and the lookups.

```toml
#:schema ./schema.json
[service]
name = "Problems"
key = "problems"
version = "1.0.0"
doc = "The error envelope and code lookups (error codes spec 9)."

[enums.ErrorClass]
doc = "What kind of failure (error codes spec 6.2)."
values = { input = 1, grant = 2, config = 3, setup = 4, network = 5, backend = 6, plugin = 7, state = 8, limit = 9, transient = 10, h7 = 11, info = 12 }

[enums.Severity]
values = { info = 1, warn = 2, error = 3, fatal = 4 }

[enums.Fixer]
values = { person = 1, author = 2, h7 = 3, none = 4 }

[enums.Retry]
values = { no = 1, yes = 2, auto = 3 }

[enums.Show]
values = { message = 1, title = 2, log = 3 }

[types.Problem]
doc = "One error or notice, as every carrier sends it."
fields = { code = { n = 1, type = "string" }, message = { n = 2, type = "string" }, next = { n = 3, type = "string" }, fix = { n = 4, type = "string?" }, cause = { n = 5, type = "string?" }, class = { n = 6, type = "ErrorClass" }, severity = { n = 7, type = "Severity" }, fixer = { n = 8, type = "Fixer" }, retry = { n = 9, type = "Retry" }, show = { n = 10, type = "Show" }, retry_after_ms = { n = 11, type = "u64?" }, from = { n = 12, type = "string", doc = "server, plugin:<name>, backend:<id> or client." }, details = { n = 13, type = "bytes" }, count = { n = 14, type = "u32?", doc = "Occurrences folded into this one by its once key." }, cause_id = { n = 15, type = "string?", doc = "The correlation id (contract 8.5)." } }

[types.CodeInfo]
doc = "Everything the registry knows about one code."
fields = { code = { n = 1, type = "string" }, area = { n = 2, type = "string" }, title = { n = 3, type = "string" }, message = { n = 4, type = "string" }, next = { n = 5, type = "string" }, fix = { n = 6, type = "string" }, doc = { n = 7, type = "string" }, class = { n = 8, type = "ErrorClass" }, severity = { n = 9, type = "Severity" }, fixer = { n = 10, type = "Fixer" }, retry = { n = 11, type = "Retry" }, show = { n = 12, type = "Show" }, fields = { n = 13, type = "list<string>" }, since = { n = 14, type = "string" }, deprecated = { n = 15, type = "string?" }, replaces = { n = 16, type = "list<string>" }, renamed_to = { n = 17, type = "string?", doc = "Set when the code asked for is an old name." }, link = { n = 18, type = "string?", doc = "fatal, unpaired or attach (error codes spec 6.5)." }, caller_fault = { n = 19, type = "bool" }, retired = { n = 20, type = "string?", doc = "Set when the code asked for is retired: the release that removed it." } }

[scopes.read]
doc = "Look up what an error code means."
basic = true

[calls.explain]
doc = "One code, core or plugin. An old name answers with the new code's info and renamed_to set."
args = { code = { n = 1, type = "string" } }
returns = { info = { n = 1, type = "CodeInfo" } }
requires = { tool = "problems:read" }
errors = ["h7/problems_unknown_code"]

[calls.list]
doc = "Every code of one owner (h7 or a plugin name), or all when unset."
args = { owner = { n = 1, type = "string?" } }
returns = { codes = { n = 1, type = "list<CodeInfo>" } }
requires = { tool = "problems:read" }

[errors.problems_unknown_code]
title = "No such error code"
doc = "Neither H7 nor a loaded plugin declares this code."
message = "{code} is not a code H7 or a loaded plugin knows"
next = "check the spelling; h7 explain --list shows every code"
fields = { code = { n = 1, type = "string" } }
class = "input"
severity = "error"
fixer = "person"
retry = "no"
```

The `[scopes]` table follows contract 7.1; if this file lands before contract plan (c) C2, it lands without `[scopes]` and `requires` names `problems:read`, which C2 then declares.

### 9.2 `ServiceError` carries a `Problem`

`emit/proto.rs` writes `common.proto` by hand. `ServiceError` gains `h7.svc.problems.Problem problem = 6;` and `common.proto` imports `h7/svc/problems.proto` (which imports nothing back). `common.proto` is not in `fields.lock` today; this change adds `ServiceError` to it, so numbers 1 to 6 are frozen.

- A new server always sets `problem`. `code`, `message`, `next`, `cause` and `details` stay filled through 0.6.x, from the problem after `show` is applied (6.6): `message` is the problem's message, which is the title when `show = "title"`. So the legacy fields never carry text that `show` withholds.
- For a renamed code, the old `code` field carries the old name until the code's `alias_until` (from `RENAMED`, 7.3), and `problem.code` carries the new one. An old client that matches the old name keeps working; a new client reads `problem`.
- Until E-7 adds this alias, no raise site sends a renamed code's new name: E-6 raises renamed codes through the generated `codes::legacy` constants, which hold the old names (plan E-6). So no window or plugin ever sees a new name without its alias.
- `gateway.Busy` stays for 0.6.x; `problem.retry_after_ms` carries the same wait.

### 9.3 Every other carrier

Each gains one optional field, `problem = { type = "problems.Problem?" }`. Its old fields stay filled for 0.6.x, the same way as `ServiceError`'s (9.2): after `show` is applied, with the old name in `code` for a renamed code. They retire at 0.7 with the contract's other old shapes (contract 9.5). Old tone and level fields (`Notice.tone`, `level`) are filled from severity by 6.3's table; their types do not change.

| Carrier | New field |
|---|---|
| `gateway.Failure` | `problem`, n = 5 |
| `tree` `events.notice` | `problem`, n = 6 |
| `tree` `nodes.Notice` props | `problem`, n = 7 (contract 6.1 takes 6 for `tone`) |
| `notices.Notice` | `problem`, n = 8 |
| `notices.raise` args | `problem`, n = 5; when set, `level`, `code`, `message` and `next` are ignored |
| `thread` `events.notice` | `problem`, n = 6 |
| `plugins` `events.stopped` | `problem`, n = 6 |
| `plugins.PluginInfo`, `nodes.Plugin` props | `problem`, the next free number after contract plan (d) D6's `refusals` |
| `intents.Reply`, `intents.Note` (contract 5.2) | `problem`, n = 5 each |

`notices.raise` keeps its owner rule, with one change: a caller may raise only codes of its own owner, and only I0 callers may raise `h7/` codes (`h7/notices_bad_notice` otherwise). The change is the owner form. Today `plugin_area` maps a plugin named `git-sync` to the owner `git_sync`, and `valid_code` refuses dashes. E-11 makes the owner the plugin name with its dashes (5.1). Through 0.6.x the service still accepts `git_sync/...` from `git-sync` and rewrites it to `git-sync/...`.

### 9.4 How the server fills it

`H7Error::to_problem(from)` builds an `h7_errors::Problem` (the plain struct of 7.3) from the code's spec: class, severity, fixer, retry and show from the registry; message, next and cause from the error; `fix` from the spec filled with the error's `fields`. `h7-services-api` converts it to the wire type. Then, in order:

1. redact (6.6);
2. apply the fixer rules (6.4): a `caller_fault` code takes the caller's fixer, and `author` without a plugin becomes `h7`;
3. apply `show` (6.6) when it leaves for a window, then fill the carrier's legacy fields from the result (9.2);
4. stamp `from` and `cause_id`.

A code the registry does not know (a bug the lints should have caught, or a plugin code of a plugin that is gone) gets class `h7`, severity `error`, fixer `h7`, retry `no`, show `title`, and raises `h7/internal` once per code with the unknown code in the cause.

### 9.5 Older and newer peers

- An older server sends no `problem`. The SDK builds one from `code` and its generated table. An unknown code there gets class `h7` and a `Warnings` entry (contract 8.4).
- A newer server may send a class value an older client does not know. The generated TS decoder (contract 6.1) maps it to `unknown`; the client renders it as `error` with no action and raises a `Warnings` entry.
- Plugin codes are never in a client's table. Their class always comes from the wire, which is why the class travels.

## 10. How clients render

### 10.1 `@h7/client` owns the policy

`sdk/ts/src/client/problems.ts` (new) exports:

```ts
export interface Presentation {
  tone: Tone                       // from severity (6.3)
  headline: string                 // the message the server sent (already shaped by show)
  next: string                     // for the person
  detail?: string                  // fix and cause, for a "details" toggle
  actions: ProblemAction[]         // from class and retry (6.2)
  retryInMs?: number               // retry = auto or yes with retry_after_ms
}
export type ProblemAction =
  | { kind: "retry" }
  | { kind: "open"; view: View }   // settings, plugins, log (plugin), picker (backend)
  | { kind: "report" }             // h7 bug
export function present(p: Problem): Presentation
export function isRetryable(e: H7Error): boolean   // retry === "yes"
export function isFatal(e: H7Error): boolean       // severity === "fatal", or an h7/ code whose CODES entry has link set (6.5)
export function isCode(e: unknown, code: ErrorCode | string): boolean   // follows replaces
```

`H7Error` gains `class`, `severity`, `fixer`, `retry`, `show`, `fix` and `from`, read from `problem` or from the generated table. `H7Error.sdk(code)` reads the generated table. `Problem` carries no area and no `link`: `isFatal` looks `link` up in `CODES` for `h7/` codes only. Plugin codes are never in `CODES` and are never fatal for a link (6.7 rule 8).

### 10.2 What clients stop doing

- No client maps codes to kinds. The TUI's `ServerError` keeps its kind field for its own code paths, filled from the class by one generated table, and is deleted when contract plan (b) B10 finishes the move to SDK models.
- No `"h7/..."` string literals in `sdk/ts/src` (outside `gen/`) or `clients/tui/src`. Flow control that must match one code uses `Codes.*` and `isCode` (L5 in 14): `Codes.THREAD_QUEUE_CHANGED` (refetch the queue), `Codes.COMMAND_THREADS_BUSY` (the stop flow).
- No suffix or prefix tests on codes.
- `h7/client_unpaired` leaves the three sets that match it. Nothing raises it.

### 10.3 Unknown codes

An unknown code renders with its title or message, tone `error`, no actions, and raises one `Warnings` entry per code per session, which `diagnostics.report` (contract 8.4) passes to the server log.

## 11. Loud once, the plugin log and intents

This section extends contract 8.1 (loud-once refusals) and 8.2 (the plugin log) from grant refusals to every code.

### 11.1 Who hears about it

| | A window asked (a command, key, button or call) | Nobody asked (a timer, event, background work) |
|---|---|---|
| `fixer = "person"` | a `reply` intent to that window, tone from severity, with `problem` | `warn` and above: one Notice; `info`: a `notify` intent with no caller, which goes to every window (contract 5.3) |
| `fixer = "author"` | a `reply` with the person's `next` ("update the plugin, or tell its author"); the plugin log gets message and `fix` | the plugin log, the `/plugin` row, and one Notice per plugin, code and plugin version |
| `fixer = "h7"` | a `reply` with the title and "h7 bug reports it"; server.log gets everything | server.log in full; one Notice per code per server run |
| `fixer = "none"` | a `reply` only when `retry` is not `auto` | server.log only (`log` level by severity) |

`fatal` adds: the process exits with the class's status (16), or the session ends with the problem as its last item. Only core codes can be `fatal` (6.7 rule 8).

The fixer here is the one after 6.4's rules, so the `author` row always has a plugin. When `fixer = "author"` and no `next` is declared, the person's next step is "update {plugin}, or tell its author: /plugin log {plugin}"; the host always fills `{plugin}`.

### 11.2 The once key

A problem's once key is its code, the values of the fields named in `once`, and the version of whoever raised it (H7's version or the plugin's). Two problems with the same key are one problem:

- The first is delivered as 11.1 says and written to server.log in full.
- Later ones only add to `count`, `last_ms` and the Notice (whose id is a hash of the key, so `notices.raise` updates it instead of adding one).
- server.log gets one summary line per key every 5 minutes while the count grows (contract 8.1's rule, for every code).
- A revive resets a plugin's keys (`/plugin reload`, `/plugin log`, a consent change: every call to the plugin book's `revived`), as PR #1868 does for refusal counts. A new plugin version needs no reset: the version is part of the key.

`once` empty means the key is the code and the raiser's version. Problems answered to a caller (the left column of 11.1) are never folded: whoever asked always gets an answer.

`h7/plugin_refused` (contract 8.1) declares `once = ["plugin", "tool"]` and its `fix` names the scope to add, from `GRANTS`. The hand `fix_for` table that PR #1868 added goes.

### 11.3 Plugin log lines

Every problem that reaches a plugin's log is one line, then its details:

```
error git/no_repo /home/me/notes is not inside a git repository (x3)
  fix:    check the folder before calling Git:Status
  next:   open a chat in a folder inside a repository
```

The level is the severity; `(xN)` appears when `count` is above 1. `/plugin log` shows full text (contract decision 11); `fix` is always shown there, because the plugin log is the author's view.

### 11.4 Intents and notices

- An error reply is a `reply` intent with `tone = error` and `problem` set (contract 5.2 `Reply.code` stays filled from it). The client draws it with `present()`.
- A passing problem is a `notify` with `problem` set. A lasting one is a Notice. Contract 5.8's table for authors stays; this spec adds that the class of an `H7Error` passed to `UI:Notify` or `Notices:Raise` decides its tone.

## 12. `h7 explain` and `/explain`

`h7 explain <code>` prints what the registry knows, offline, from the binary:

```
$ h7 explain h7/limited
h7/limited was renamed to h7/backend_limited in 0.6.0.

h7/backend_limited: The backend's plan limit is hit
  class:  limit · error · you can fix it · try again later
  next:   wait until the limit resets, then try again
  doc:    The backend's last usage report said its plan limit is hit, so a helper call
          was refused before any CLI ran. It runs again once the reset time named in
          the report passes.
  since:  0.6.0
```

- A bare name tries `h7/` first: `h7 explain git_not_repo`.
- A plugin code (`git/no_repo`) is read from the installed plugin's manifest under `H7_HOME`. When the server is running, `problems.explain` answers instead, so dev plugins are covered. When neither knows it, the registry index (`marketplace.json`) is tried.
- `--list [owner|area]` lists codes with their title and class. `--json` prints `CodeInfo`.
- An unknown code exits 2 with `h7/problems_unknown_code` and up to three nearest codes by edit distance.
- Renamed and retired codes are read from `RENAMED` and `RETIRED` (7.3): a retired code answers with the release that removed it, its replacement and its one-line doc. This includes the 0.5 API codes.

`h7` is the TUI binary, and it routes only some first words to other programs (`clients/tui/src/args.ts`); anything else starts a run. So `explain` joins `plugin`, `update`, `bug`, `debug`, `dev` and `stop` there: `h7 explain ...` forwards to `h7-server explain ...` with `runServer("explain", argv)`, as `bug.ts` does for `h7 bug`, and exits with its status. The command itself lives in `h7-server`.

`/explain <code>` is a server built-in (an extension of contract 6.5's built-in list). It returns a `reply` intent with the same text, so every client has it.

## 13. The generated reference page

The page lives at `docs/errors.md` in the repo (the path contract 8.9 names). Today the docs emitter writes `docs/errors.md`, `docs/index.md` and `docs/<service>.md` under `--out`, which `regen.yml` points at a temp folder, so nothing reaches the repo. That does not change for the other pages. A new generator flag, `--errors-page <path>`, writes only the errors page to the given path; `regen.yml` passes `--errors-page docs/errors.md` from the repo root and commits the result with the other generated files. With `--check`, the generator renders the page in memory and fails when it differs from the committed `docs/errors.md`. The page has:

1. How to read a code: owner, name, area; the class table of 6.2; the severity, fixer, retry and show meanings; how to run `h7 explain`.
2. One section per area, in a fixed order (core first). Each code is a heading with a stable anchor (`#h7-backend_limited`), a line of badges (`limit · error · you · try again later`), then title, doc, message template, next, fix, since, and "renamed from" names.
3. Renamed and retired codes, with their replacement.
4. A pointer to plugin codes: each plugin's page on the registry site, built from `marketplace.json`.

The page replaces the generator's `errors()` table in `emit/docs.rs`. The docs link checker covers it. `--check` fails when it is stale.

## 14. Lints in CI

| # | Where | Fails on |
|---|---|---|
| L1 | the generator | a code without `class`, `severity`, `fixer`, `retry` or `title`; a rule of 6.7 broken; a duplicate code; an unknown area |
| L2 | the generator `--check` | `errors.lock` stale or violated (7.4) |
| L3 | the generator `--check` | any generated file of 7.3 stale |
| L4 | `devtools/lints/tests/it/code_literals.rs` (new) | a `"h7/..."` literal in crate code under `CORE_DIRS` outside `server/errors/src/gen/` and `server/services/gen/src/error.rs` (the generator's own codes, 7.3); tests are exempt. Replaces `codes_registered.rs` and `codes_unique.rs`: with constants only, an unregistered code does not compile. |
| L5 | `devtools/lints/codes.py --ts` (new) | a `"h7/` literal in `sdk/ts/src` outside `gen/` or in `clients/tui/src`; `.endsWith(` or `.startsWith(` applied to a code |
| L6 | `devtools/lints/codes.py --py` | a `"h7/` literal in `packaging/` outside `codes.py` |
| L7 | `devtools/lints/codes.py --docs` | an `h7/<name>` in `docs/` (not `docs/archive` or `docs/superpowers`) or in a `.d.luau` under `devtools/docs/types` that is not a registered, renamed or retired code. The 0.5 API codes are retired (Appendix B), so the 0.5 docs and `h7.d.luau` pass until contract plan (c) rewrites them; a retired name in a page about 0.6 is reported by E-16's pass |
| L8 | `plugin check` | the checks of 8.5, for every in-repo plugin |
| L9 | `devtools/registry/gates.py` | a published plugin version with an incomplete code, or a removed code without `replaces` or a major bump |

`clients/desktop` is outside L5 until Bressie10 adopts it (17).

## 15. Deprecating, renaming and retiring

- **Rename.** Declare the new code with `replaces = ["h7/old"]`. The lock records the old name as `renamed`, with `alias_until` set to the next minor release line (`0.7.0` for every rename in this spec). Until then the old name resolves everywhere (`Registry::by_text`, `isCode`, `h7:Is`, `h7 explain`) and the legacy wire `code` field carries it (9.2). After it, only explain and the lock know it.
- **Deprecate.** Set `deprecated = "<version>"`. The generated Rust constant gets `#[deprecated]`; CI denies warnings, so a new use fails unless it carries `#[allow(deprecated)]` with a dated reason. `h7 explain` and the page say when it goes.
- **Retire.** Remove the entry and mark it `retired` in the lock with `replaced_by` if there is one. A retired name is never reused.
- **Change a class.** Class, severity, fixer, retry and show may change in any release. They are data, not wire shape. The change is listed in the changelog because clients may behave differently.
- **Plugins** follow the same keys in `plugin.toml`. The registry gate (L9) treats a removed code like a removed export.

## 16. Exit status

`h7-server` (`fail()` in `main.rs`), `h7 update` (`h7up`), `h7 plugin` (`h7pkg`) and the `h7` launcher exit with the status of the failing code's class (6.2): 1 for `h7` and anything unclassified, 2 to 11 for the others. Two exceptions:

- **Interrupts.** A run the person stops with Ctrl+C exits 130, as `h7up` does today. A run that ends in `h7/cancelled` (class `info`) exits 130 too, never 0.
- **`info`.** Exit 0 is only for an `info` code that ends a run that did what was asked (for example `h7/import05_done`). No failed run exits 0.

What changes for usage errors: `h7up` and `h7pkg` already exit 2 for usage, which is class `input`, so they do not change. `h7-server` exits 1 for every failure today, parse and usage errors included (`fail()` returns `ExitCode::FAILURE`); after E-8 its usage errors (`h7/server_usage`) exit 2.

`h7up` and `h7pkg` print plain text today (`error: ...`, usage lines). They get codes of their own, raised from the generated `codes.py`:

| Code | Class | Used for |
|---|---|---|
| `h7/update_usage` | input | every usage line of `h7 update` |
| `h7/update_managed` | setup | H7 was installed by a package manager that updates it |
| `h7/update_failed` | setup | the `Failure` class in `h7up/core.py` |
| `h7/update_io` | setup | an `OSError` while updating |
| `h7/pkg_usage` | input | every usage line of `h7 plugin` |
| `h7/pkg_not_in_06` | input | a command or flag not in 0.6 (`scaffold.NOT_IN_06`) |
| `h7/pkg_failed` | setup | `error: ...` failures in `h7pkg/cli.py` |
| `h7/pkg_txn_recovered` | setup | renamed from `h7/txn_recovered` |

The `h7` launcher (`clients/tui/src/update.ts`, `plugin.ts`, `bug.ts`, `main.tsx`) passes a child's exit status through unchanged, and 130 when the child dies on Ctrl+C. Its own failures exit 1 with plain text today. They get `client_` codes, printed in the same `message: code` and `next:` form:

| Code | Class | Used for |
|---|---|---|
| `h7/client_no_python` | setup | `h7 update` or `h7 plugin` finds no Python 3.9 or later |
| `h7/client_no_updater` | setup | the `h7up` or `h7pkg` package is missing beside the install |
| `h7/client_spawn_failed` | setup | the launcher cannot run Python or `h7-server` (`h7: cannot run h7-server ...`) |
| `h7/client_crashed` | h7 | an error reaches `main().catch` |

Scripts that check for exit status 1 after a failure see other numbers now. The changelog says so.

## 17. Desktop

The desktop keeps its own `codeFor`, hand sets and `h7/desktop_*` codes until Bressie10 decides. The contract's desktop proposal PR (contract 9.4, plan (b) B12) gains one section: render `present()` instead of `codeFor`; read `Codes.*`; rename `h7/desktop_unbound` and `h7/desktop_no_address_of` to the `client_` codes; drop `h7/client_unpaired`; and in `src-tauri`, read `problem` from `ServiceError` when relaying. The registry keeps the `desktop_` names as `replaces` of the `client_` codes until he lands it.

## 18. Migration

### 18.1 Order

1. The generator learns areas, classes and the lock (E-1).
2. Every core code moves into the schema with its class from Appendix B; `h7_errors::BUILTIN` becomes generated (E-2). Nothing on the wire changes yet.
3. Generated tables, the page and `h7 explain` (E-3 to E-5), and Rust literals become constants (E-6). Renamed codes are still raised under their old names (`codes::legacy`), so nothing a window or plugin sees changes.
4. The envelope (E-7), which switches renamed codes to their new names and sends the old name in every legacy field in the same change, and the server's policies (E-8), then the SDK and TUI (E-9, E-10).
5. Plugin codes (E-11, E-12), loud once for every code (E-13), Python (E-14), default plugins (E-15), docs (E-16).
6. At 0.7: aliases end, old carrier fields retire (E-18).

### 18.2 Compatibility

- Wire: every change is an optional field or a new service; old clients attach and read the old fields. The `problems.v1` capability tells a client the server sends `problem`.
- Codes: 69 renames keep their old names working until 0.7.0, on the wire and in Luau, from the first release that has any of this work: no renamed name leaves the server without its alias (9.2). 7 codes with two texts get one text. No other code changes name. Two codes change class: `h7/git_failed` and `h7/tools_failed` (Appendix B).
- Plugins: API 3 manifests use the new `[errors]` keys; `migrate` writes them. Matching by `err.code ==` keeps working; `plugin check` suggests `h7:Is`.
- Plugin owners: a plugin whose name has a dash raises codes under its real name (`git-sync/...`). The notices service accepts the old underscore form from it through 0.6.x and rewrites it (5.1, 9.3).
- Exit status: see 16.

### 18.3 Codes the contract spec adds

The contract names codes that must be registered with a class. They are declared in the task that first raises them (contract plans), with these classes:

| Code | Class | Severity | Fixer | Retry |
|---|---|---|---|---|
| `h7/intent_caller_gone` | state | warn | none | no |
| `h7/intent_declined` | setup | warn | person | no |
| `h7/intent_not_yours` | plugin | error | author | no |
| `h7/plugin_command_unhandled` | plugin | error | author | no |
| `h7/plugin_refused` | grant | warn | author | no |
| `h7/plugin_api_old` | plugin | error | author | no |
| `h7/name_collision` | config | warn | person | no |
| `h7/unsupported` | setup | error | h7 | no |
| `h7/parked` | setup | error | h7 | no |

### 18.4 Codes this spec adds

`h7/problems_unknown_code` (input), `h7/plugin_code_foreign` (plugin), `h7/plugin_code_undeclared` (renamed from `h7/undeclared_code`), `h7/check_code_undeclared`, `h7/check_code_unknown`, `h7/check_code_foreign` (plugin, error), `h7/check_code_renamed`, `h7/check_code_unused` (plugin, warn), the Python codes of 16, and the launcher's `client_` codes of 16.

## 19. Testing

Follow `docs/contributing/testing.md`. The gate is GitHub `ci` on Linux and Windows; no local cargo builds, no devbox.

- **Generator.** Table tests for each rule of 6.7 and 7.4, each refused with a clear message. Golden output for `specs.rs`, `codes.rs`, `errors.ts`, `errors.json`, `codes.py`, `Errors.d.luau` and `docs/errors.md` from a small fixture schema.
- **Registry.** `by_text` resolves a `replaces` name; the generated `BUILTIN` has every live code of Appendix B, service codes included, and no code twice; `RETIRED` has the 29 0.5 API codes; the seven merged codes have one spec each.
- **Envelope.** A Rust `H7Error` round-trips through `ServiceError.problem` into a TS `H7Error` with every class field; an older-server reply with no `problem` gets its class from the table; a renamed code shows the old name in `code` and the new one in `problem.code`; `show = "title"` never sends the raise-site text, in `problem` or in any legacy field; `show = "log"` never becomes a notice.
- **Fixer rules.** A plugin's call failing with `h7/bad_argument` (a `caller_fault` code) reaches the plugin with fixer `author`, and the person's notice names the plugin; the same code from a TUI call has fixer `h7`; a plugin's call failing with `h7/consent_needed` or `h7/git_not_repo` keeps fixer `person`.
- **Once.** 300 occurrences of one key give one Notice with `count = 300`, one full server.log line and one summary line per 5 minutes on a test clock; a revive (`/plugin reload`) and a new plugin version each raise it again.
- **SDK.** `present()` for every class; `isCode` follows renames; the generated `FATAL_CODES`, `ATTACH_FATAL` and `NOT_PAIRED` equal the table of 6.5 exactly (today's hand sets less `h7/client_unpaired`).
- **Plugins.** `h7:Error` fills vars; an undeclared code raises `h7/plugin_code_undeclared` once; a forged `h7/git_failed` table becomes `h7/plugin_code_foreign`; a passed-through `h7/git_not_repo` stays; `h7:Is` follows a rename; each `plugin check` code of 8.5 on a fixture plugin.
- **CLI.** `h7 explain` (through the `h7` launcher and `h7-server`) for a core code, a renamed code, a plugin code, a retired 0.5 code and an unknown code; exit status per class for `h7-server`, `h7up`, `h7pkg` and the launcher; 130 on an interrupt and on `h7/cancelled`.
- **Lints.** Each of L4 to L7 on a fixture with one planted violation.

## 20. Order of work

This plan sits beside the contract plans, not inside one of them. Its first tasks have no code dependency on plans (a) to (d). Like D4, which they replace, they need the owner's approval to start before plan (c) is merged (contract decision 14).

```
E-1 -> E-2 -> { E-3, E-4, E-5, E-6a, E-6b, E-6c }
              E-6a, E-6b, E-6c -> E-6d
              E-3 -> E-14
E-2 + E-6d + contract A1 -> E-7
E-7 + contract A3 + contract A5 -> E-8
E-3 + E-7 + contract A8 -> E-9
E-9 + contract A11 -> E-10
E-9 + contract B12 -> E-17 (a commit on B12's branch)
E-2 + E-3 + contract C8 -> E-11 -> { E-12 (+ contract C6, C7), E-15 (+ contract C9) }
E-7 + E-11 + contract D6 -> E-13
E-5 + E-10 + E-11 -> E-16
at 0.7 -> E-18
```

Schema tasks (E-2, E-7) never run in parallel with each other or with a contract schema task, because each regenerates `fields.lock` and `sdk/ts/src/gen/*`.

Plan (d) task D4 is replaced by E-3, E-4 and E-5. Plan (d) D13's mention of `h7 explain` points at E-5. E-5 edits `docs/superpowers/plans/2026-12-30-contract-d-silent-failures.md` to say so in D4 and D13. E-2 adds a note to contract plans (a) and (d) that every `[errors.*]` entry they add (A1's intent codes and `h7/plugin_command_unhandled`, D6's `h7/plugin_refused`, D7's use of `h7/plugin_command_unhandled`) carries the class keys of 18.3.

## 21. Open risks

1. **Wrong classes.** Appendix B is one reading of 354 codes. A wrong class shows the wrong action. Classes are data and cheap to change (15); the reference page makes them easy to review.
2. **Exit status change.** Scripts that test for `1` after a failure break. There are none in this repo outside tests; the changelog names it.
3. **Rename churn.** 69 renames touch plugin check output and some docs. Aliases cover 0.6.x; the lint L7 finds stale docs.
4. **Envelope size.** `Problem` repeats the old fields during 0.6.x. A few dozen bytes per error; errors are rare compared to tree traffic.
5. **Hidden text.** `show = "title"` hides text a person might want. The full text is in `/log`, the plugin log and `h7 debug`, and `present()` offers a "details" toggle with `fix` and `cause` where the server sent them.
6. **Auto retry abuse.** A plugin could mark a code `transient` to get retries. Clients never auto-retry a plugin's call more than the SDK's cap (6.5), and `retry = "auto"` from a plugin is treated as `yes`.
7. **Desktop lag.** The desktop keeps its own mapping until its proposal lands; it may show different words than the TUI for the same code. The parity ledger records it as a dated gap.

## Appendix A: where this spec extends the contract spec

| Contract section | Extension here |
|---|---|
| 3, principle 8 (loud once) | applies to every code through `fixer` and `once` (11) |
| 5.2 `intents.Reply`, `intents.Note` | gain `problem` (9.3) |
| 5.4 `inv:Fail` | also takes an `H7Error` (8.2) |
| 5.8 `Notices:Raise`, `UI:Notify` | take an `H7Error`; its class decides tone (8.2, 11.4) |
| 6.1 `Notice.tone` | `Notice` also gains `problem`, n = 7 (9.3); `tone` keeps its `thread.Level` type and is filled from severity (6.3) |
| 6.5 server built-ins | adds `/explain` (12) |
| 7.1 local services and loader | the loader also reads `errors/` (7.1) |
| 7.2 committed generated files | adds `errors.json`, `codes.py`, `Errors.d.luau`, `server/errors/src/gen/*` (7.3) |
| 7.3 `plugin check` static passes | adds the code passes (8.5) |
| 7.7 API 3 manifests and `migrate` | new `[errors]` keys and their migration (8.1) |
| 8.1 loud-once refusals | generalised by the once key; `fix_for` replaced by the spec's `fix` (11.2) |
| 8.2 plugin log | line format with `fix` (11.3) |
| 8.3 `h7/unsupported` | registered with a class (18.3) |
| 8.4 `Warnings`, `diagnostics.report` | unknown codes and classes report there (9.5, 10.3) |
| 8.9 `docs/errors.md`, `h7 explain` | one namespace, every code classified, plugin codes, renames; replaces plan (d) D4 (12, 13) |
| 9.4 desktop proposal | one more section (17) |

## Appendix B: every existing code

One row per code that exists today. "Code today" is its current name; "New code" is "same" unless it is renamed. Classes follow 6.2; Sev is severity; Show is `message` unless noted. The `caller_fault` codes are listed in 6.4 and the `link` codes in 6.5; no other code sets either key.

`h7/git_failed` is class `state` with `show = "message"`: git exits with an error mostly because of the repository's state (a dirty tree, a conflict, a branch that exists), and its stderr, already redacted for credentials (`git.toml`), is the only useful text. `h7/tools_failed` is class `plugin` with fixer `author`, because a tool's owner is a plugin; its `fix` is "make the tool's handler return a result or a coded error".

Seven codes appear in two catalogs today with different words (`config_invalid`, `dep_missing`, `lazy_lasting`, `manifest_invalid`, `needs_migrate`, `runs_parked`, `service_undeclared`). Each is one row here; E-2 writes one title and doc for it from the two texts. `h7/internal` has two texts (`BUILTIN` and `ir::BUILTIN_ERRORS`); `BUILTIN`'s wins.

#### `core` (no prefix, a closed list; today in `h7_errors`, `ir::BUILTIN_ERRORS`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/internal` | same | h7 | error | h7 | no | title |
| `h7/bad_argument` | same | input | error | author | no | message |
| `h7/bad_request` | same | input | error | author | no | message |
| `h7/busy` | same | transient | warn | none | auto | message |
| `h7/denied` | same | grant | error | person | no | message |
| `h7/unknown_method` | same | input | error | person | no | message |
| `h7/unavailable` | same | setup | error | h7 | no | message |
| `h7/cancelled` | same | info | info | none | no | message |

#### `config` (prefix config_; today in `h7_errors::BUILTIN`, `config.toml` (schema))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/config_invalid` | same | config | error | person | no | message |
| `h7/config_stale` | same | state | warn | person | yes | message |
| `h7/config_bad_settings` | same | input | error | person | no | message |

#### `isolation` (prefix isolation_; today in `h7_errors::BUILTIN`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/isolation_looser` | same | grant | error | person | no | message |
| `h7/isolation_above_max` | same | config | error | person | no | message |
| `h7/isolation_unavailable` | same | setup | error | h7 | no | message |
| `h7/isolation_fell_back` | same | info | warn | none | no | message |

#### `server` (prefix server_; today in `h7_server::error::codes`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/trace_setup` | same | setup | warn | person | no | message |
| `h7/server_usage` | same | input | error | person | no | message |
| `h7/server_start` | same | setup | fatal | person | no | message |
| `h7/server_old_home` | same | setup | error | person | no | message |
| `h7/server_unencodable` | same | h7 | error | h7 | no | title |
| `h7/import05_done` | same | info | info | none | no | message |
| `h7/import05_partial` | same | info | warn | person | no | message |
| `h7/import05_transcript` | same | info | warn | none | no | message |
| `h7/import05_queued` | same | info | warn | person | no | message |
| `h7/import05_interrupted` | same | info | warn | none | no | message |
| `h7/import05_notice` | same | info | info | none | no | message |
| `h7/pair_invalid` | same | input | error | person | no | message |
| `h7/bug_report` | same | setup | error | person | yes | message |
| `h7/svc_call_failed` | same | transient | error | none | yes | message |
| `h7/svc_call_timeout` | same | transient | error | none | yes | message |
| `h7/svc_busy` | same | transient | warn | none | auto | message |
| `h7/svc_log_too_long` | same | h7 | warn | h7 | no | message |
| `h7/svc_no_outbound` | same | h7 | error | h7 | no | message |
| `h7/registry_invalid` | same | h7 | fatal | h7 | no | message |

#### `backend` (prefix backend_; today in `h7_backend_runtime::codes`, `backends/contract`, `backends/api`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/backend_spawn_failed` | same | setup | error | person | no | message |
| `h7/backend_exited` | same | backend | error | none | auto | message |
| `h7/backend_rpc_error` | same | backend | error | person | no | message |
| `h7/backend_stalled` | same | transient | warn | none | auto | message |
| `h7/backend_input_refused` | same | input | error | person | no | message |
| `h7/backend_record_failed` | same | h7 | error | h7 | no | message |
| `h7/backend_version` | same | setup | error | person | no | message |
| `h7/backend_api_request` | same | h7 | error | h7 | no | message |
| `h7/backend_bad_line` | same | backend | warn | h7 | no | message |
| `h7/backend_catalog_bad_default` | same | backend | warn | h7 | no | message |
| `h7/backend_catalog_duplicate` | same | backend | warn | h7 | no | message |
| `h7/backend_catalog_empty_id` | same | backend | warn | h7 | no | message |
| `h7/backend_catalog_many_defaults` | same | backend | warn | h7 | no | message |
| `h7/backend_catalog_no_label` | same | backend | warn | h7 | no | message |
| `h7/backend_declined` | same | info | warn | none | no | message |
| `h7/backend_error` | same | backend | error | person | no | message |
| `h7/backend_manifest` | same | config | error | person | no | message |
| `h7/backend_refused` | same | backend | error | person | no | message |
| `h7/backend_turn_failed` | same | backend | error | person | no | message |
| `h7/backend_turn_stopped` | same | info | warn | person | no | message |
| `h7/backend_unsupported` | same | backend | warn | h7 | no | message |
| `h7/backend_api_http` | same | network | error | none | yes | message |
| `h7/backend_api_tool_input` | same | backend | warn | none | no | message |
| `h7/backend_helper_failed` | same | backend | error | person | yes | message |
| `h7/limited` | `h7/backend_limited` | limit | error | person | yes | message |
| `h7/helper_timeout` | `h7/backend_helper_timeout` | transient | error | none | yes | message |

#### `warden` (prefix grant_ for new codes; today in `warden/src/refusal.rs`, `identity/src/grant.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/budget_concurrency` | same | limit | warn | none | auto | message |
| `h7/budget_tokens` | same | limit | error | person | no | message |
| `h7/budget_wall` | same | limit | error | person | no | message |
| `h7/grant_expired` | same | grant | error | none | auto | message |
| `h7/grant_invalid` | same | h7 | error | h7 | no | message |
| `h7/grant_missing` | same | h7 | error | h7 | no | message |
| `h7/grant_owner_mismatch` | same | grant | error | person | no | message |
| `h7/grant_sender_mismatch` | same | network | error | none | no | log |
| `h7/grant_unknown_ref` | same | grant | error | person | no | message |
| `h7/grant_untrusted` | same | grant | error | person | no | message |
| `h7/grant_unknown_version` | same | setup | error | person | no | message |
| `h7/grant_widens` | same | grant | error | person | no | message |
| `h7/grant_owner_changed` | same | grant | error | person | no | message |
| `h7/grant_too_large` | same | limit | error | person | no | message |
| `h7/link_control` | same | h7 | error | h7 | no | log |
| `h7/no_workspace` | same | grant | error | person | no | message |
| `h7/path_outside_workspace` | same | grant | error | person | no | message |
| `h7/jail_root` | same | setup | error | person | no | message |
| `h7/bad_path` | same | input | error | person | no | message |
| `h7/read_only` | same | grant | error | person | no | message |
| `h7/tool_not_granted` | same | grant | error | person | no | message |
| `h7/tool_paths_unknown` | same | h7 | error | h7 | no | message |
| `h7/unknown_cause` | same | h7 | error | h7 | no | log |
| `h7/unknown_event` | same | input | error | author | no | message |
| `h7/workspace_unknown` | same | state | error | person | no | message |

#### `store` (prefix store_; today in `store/src/error.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/store_bad_chain` | same | h7 | error | h7 | no | title |
| `h7/store_blob_corrupt` | same | h7 | error | h7 | no | title |
| `h7/store_busy` | same | transient | warn | none | auto | message |
| `h7/store_corrupt` | same | h7 | error | h7 | no | title |
| `h7/store_hash_mismatch` | same | h7 | error | h7 | no | title |
| `h7/store_index` | same | h7 | error | h7 | no | title |
| `h7/store_io` | same | setup | error | person | yes | message |
| `h7/store_locked` | same | setup | fatal | person | no | message |
| `h7/store_not_empty` | same | h7 | error | h7 | no | title |
| `h7/store_search` | same | h7 | error | h7 | no | title |
| `h7/store_seq_ahead` | same | h7 | error | h7 | no | title |
| `h7/store_task` | same | h7 | error | h7 | no | title |
| `h7/store_too_large` | same | limit | error | person | no | message |
| `h7/store_workspace_mismatch` | same | setup | error | person | no | message |

#### `tree` (prefix tree_; today in `statetree/src/error.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/tree_bad_checkpoint` | same | h7 | warn | h7 | auto | title |
| `h7/tree_checkpoint_version` | same | info | warn | none | no | title |
| `h7/tree_deriver` | same | h7 | error | h7 | no | title |
| `h7/tree_duplicate_kind` | same | h7 | error | h7 | no | title |
| `h7/tree_not_ephemeral` | same | h7 | error | h7 | no | title |
| `h7/tree_source` | same | h7 | error | h7 | no | title |
| `h7/tree_stopped` | same | h7 | error | h7 | no | title |
| `h7/tree_unknown_prop` | same | h7 | error | h7 | no | title |
| `h7/tree_unknown_type` | same | h7 | error | h7 | no | title |
| `h7/tree_wrong_kind` | same | h7 | error | h7 | no | title |

#### `wire` (prefix wire_; today in `wire/src/error.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/wire_bad_envelope` | same | h7 | error | h7 | no | title |
| `h7/wire_bad_frame` | same | h7 | error | h7 | no | title |
| `h7/wire_bad_key` | same | setup | error | person | no | message |
| `h7/wire_bad_proof` | same | grant | error | person | no | message |
| `h7/wire_busy` | same | transient | warn | none | auto | message |
| `h7/wire_closed` | same | network | error | none | yes | message |
| `h7/wire_credit_exceeded` | same | h7 | error | h7 | no | title |
| `h7/wire_duplicate_link` | same | transient | warn | none | auto | message |
| `h7/wire_endpoint` | same | config | error | person | no | message |
| `h7/wire_entropy` | same | setup | fatal | person | no | message |
| `h7/wire_feature_missing` | same | setup | error | person | no | message |
| `h7/wire_frame_too_large` | same | limit | error | h7 | no | message |
| `h7/wire_handshake` | same | network | error | none | yes | message |
| `h7/wire_io` | same | network | error | none | yes | message |
| `h7/wire_no_route` | same | network | error | none | yes | message |
| `h7/wire_not_admitted` | same | grant | error | person | no | message |
| `h7/wire_peer_down` | same | network | error | none | yes | message |
| `h7/wire_peer_key` | same | grant | error | person | no | message |
| `h7/wire_protocol` | same | h7 | error | h7 | no | title |
| `h7/wire_public_listen` | same | config | error | person | no | message |
| `h7/wire_quic` | same | network | error | none | yes | message |
| `h7/wire_refused` | same | grant | error | person | no | message |
| `h7/wire_spoofed` | same | grant | error | h7 | no | log |
| `h7/wire_text_frame` | same | input | error | author | no | message |
| `h7/wire_timeout` | same | transient | error | none | yes | message |
| `h7/wire_tls` | same | network | error | none | yes | message |
| `h7/wire_version` | same | setup | error | person | no | message |
| `h7/wire_ws` | same | network | error | none | yes | message |

#### `identity` (prefix identity_; today in `identity/src/error.rs`, `limits.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/identity_io` | same | setup | error | person | no | message |
| `h7/identity_bad_key` | same | setup | error | person | no | message |
| `h7/identity_bad_name` | same | input | error | person | no | message |
| `h7/identity_bad_public_key` | same | input | error | person | no | message |
| `h7/identity_bad_signature` | same | grant | error | person | no | message |
| `h7/identity_encode` | same | h7 | error | h7 | no | message |
| `h7/identity_rng` | same | setup | fatal | person | no | message |
| `h7/identity_bad_keyring` | same | setup | error | person | no | message |
| `h7/identity_petname_taken` | same | state | error | person | no | message |
| `h7/identity_key_kind_changed` | same | grant | error | person | no | message |
| `h7/bad_workspace_handle` | same | input | error | author | no | message |
| `h7/bad_workspace_subdir` | same | input | error | author | no | message |
| `h7/bad_tool_name` | same | input | error | author | no | message |
| `h7/grant_no_owner` | same | h7 | error | h7 | no | message |
| `h7/grant_bad_owner` | same | input | error | person | no | message |
| `h7/grant_value_too_large` | same | limit | error | person | no | message |

#### `vault` (prefix vault_; today in `warden/src/vault.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/vault_bad_name` | same | input | error | person | no | message |
| `h7/vault_bad_env_key` | same | input | error | person | no | message |
| `h7/vault_missing` | same | state | error | person | no | message |
| `h7/vault_io` | same | setup | error | person | no | message |
| `h7/vault_parse` | same | setup | error | person | no | message |
| `h7/vault_too_open` | same | setup | error | person | no | message |

#### `gateway` (prefix gateway_; today in `gateway/src/error.rs`, `gateway.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/gateway_client_gone` | same | state | info | none | no | log |
| `h7/gateway_grant` | same | h7 | error | h7 | no | log |
| `h7/gateway_too_many_subs` | same | limit | warn | h7 | yes | message |
| `h7/gateway_already_attached` | same | input | error | h7 | no | message |
| `h7/gateway_not_attached` | same | transient | warn | none | auto | message |
| `h7/gateway_unknown_remote` | same | setup | error | person | no | message |
| `h7/gateway_wrong_direction` | same | input | error | h7 | no | message |
| `h7/gateway_no_handler` | same | setup | error | person | no | message |
| `h7/gateway_not_granted` | same | grant | error | person | no | message |
| `h7/gateway_bad_request` | same | input | error | h7 | no | message |
| `h7/gateway_refused` | same | grant | error | person | no | message |
| `h7/gateway_session_failed` | same | transient | error | none | auto | message |

#### `prompt` (prefix prompt_; today in `gateway.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/prompt_answered` | same | state | info | person | no | message |
| `h7/prompt_expired` | same | state | info | person | no | message |
| `h7/prompt_unknown` | same | state | info | person | no | message |

#### `kernel` (prefix actor_; today in `h7_kernel::notice::codes`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/actor_restarted` | same | h7 | warn | h7 | auto | message |
| `h7/actor_failed` | same | h7 | error | h7 | auto | message |
| `h7/actor_undelivered` | same | transient | warn | none | yes | message |
| `h7/actor_cold` | same | h7 | error | h7 | auto | message |

#### `placement` (prefix placement_; today in `placement/src/error.rs`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/placement_unknown_node` | same | state | error | person | no | message |
| `h7/placement_no_backend` | same | setup | error | person | no | message |
| `h7/placement_stale` | same | network | warn | none | yes | message |
| `h7/placement_remote` | same | setup | error | h7 | no | message |
| `h7/placement_owner` | same | grant | error | none | no | log |
| `h7/placement_bad_message` | same | h7 | error | h7 | no | title |

#### `plugin` (prefix plugin_; today in `h7_plugins_runtime::error`, `h7_server::plugin_cmd::codes`, `plugin.toml`, `plugins.toml`, `core_errors.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/plugin_error` | same | plugin | error | author | no | message |
| `h7/plugin_problems` | same | plugin | error | author | no | message |
| `h7/plugin_folder` | same | input | error | author | no | message |
| `h7/plugin_flood` | same | plugin | warn | author | auto | message |
| `h7/task_failed` | `h7/plugin_task_failed` | plugin | error | author | no | title |
| `h7/too_many` | `h7/plugin_too_many` | plugin | error | author | no | message |
| `h7/call_failed` | `h7/plugin_call_failed` | plugin | error | author | no | message |
| `h7/dep_missing` | `h7/plugin_dep_missing` | setup | error | person | no | message |
| `h7/export_cycle` | `h7/plugin_export_cycle` | plugin | error | author | no | message |
| `h7/lazy_lasting` | `h7/plugin_lazy_lasting` | plugin | error | author | no | message |
| `h7/not_async` | `h7/plugin_not_async` | plugin | error | author | no | message |
| `h7/service_undeclared` | `h7/plugin_service_undeclared` | plugin | error | author | no | message |
| `h7/service_unknown` | `h7/plugin_service_unknown` | setup | error | person | no | message |
| `h7/service_version` | `h7/plugin_service_version` | setup | error | person | no | message |
| `h7/stream_overrun` | `h7/plugin_stream_overrun` | plugin | warn | author | auto | message |
| `h7/json` | `h7/plugin_json_invalid` | input | error | author | no | message |
| `h7/runs_parked` | `h7/plugin_runs_parked` | info | warn | author | no | message |
| `h7/plugin_stopped` | same | transient | error | none | auto | message |
| `h7/plugin_ui_unknown` | same | state | warn | none | no | message |
| `h7/plugin_unknown` | same | input | error | person | no | message |
| `h7/plugin_install` | same | setup | error | person | yes | message |
| `h7/consent_needed` | same | grant | warn | person | no | message |
| `h7/plugin_declined` | same | grant | info | person | no | message |
| `h7/api_mismatch` | `h7/plugin_api_mismatch` | setup | error | person | no | message |
| `h7/h7_too_old` | `h7/plugin_needs_newer_h7` | setup | error | person | no | message |
| `h7/dep_version` | `h7/plugin_dep_version` | setup | error | person | no | message |
| `h7/export_missing` | `h7/plugin_export_missing` | setup | error | person | no | message |
| `h7/export_version` | `h7/plugin_export_version` | setup | error | person | no | message |
| `h7/dep_cycle` | `h7/plugin_dep_cycle` | plugin | error | author | no | message |
| `h7/dep_blocked` | `h7/plugin_dep_blocked` | setup | error | person | no | message |
| `h7/conflict` | `h7/plugin_conflict` | config | error | person | no | message |
| `h7/setting_invalid` | `h7/plugin_setting_invalid` | config | warn | person | no | message |
| `h7/setting_unknown` | `h7/plugin_setting_unknown` | config | warn | person | no | message |
| `h7/legacy_setting` | `h7/plugin_setting_legacy` | config | info | person | no | message |
| `h7/config_private` | `h7/plugin_config_private` | plugin | info | author | no | message |
| `h7/header_mismatch` | `h7/plugin_header_mismatch` | plugin | warn | author | no | message |
| `h7/load_failed` | `h7/plugin_load_failed` | plugin | error | author | no | message |
| `h7/undeclared_code` | `h7/plugin_code_undeclared` | plugin | warn | author | no | message |
| `h7/stale_form` | `h7/plugin_settings_stale` | state | info | person | no | message |
| `h7/trust_lost` | `h7/plugin_trust_lost` | grant | warn | person | no | message |
| `h7/overrun` | `h7/plugin_overrun` | plugin | warn | author | no | message |
| `h7/faulted` | `h7/plugin_faulted` | plugin | error | author | no | message |

#### `manifest` (prefix manifest_; today in `h7_plugins_host::manifest`, `core_errors.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/manifest_invalid` | same | plugin | error | author | no | message |
| `h7/needs_migrate` | `h7/manifest_needs_migrate` | plugin | error | author | no | message |
| `h7/name_legacy` | `h7/manifest_name_legacy` | plugin | warn | author | no | message |

#### `check` (prefix check_; today in `core_errors.toml` (`plugin check`))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/layout` | `h7/check_layout` | plugin | error | author | no | message |
| `h7/raw_colour` | `h7/check_raw_colour` | plugin | error | author | no | message |
| `h7/service_unused` | `h7/check_service_unused` | plugin | warn | author | no | message |
| `h7/scope_denied` | `h7/check_scope_missing` | plugin | error | author | no | message |
| `h7/setting_getter` | `h7/check_setting_getter` | plugin | error | author | no | message |
| `h7/store_undeclared` | `h7/check_store_undeclared` | plugin | error | author | no | message |
| `h7/store_migration` | `h7/check_store_migration` | plugin | error | author | no | message |
| `h7/binding_undeclared` | `h7/check_binding_undeclared` | plugin | error | author | no | message |
| `h7/lazy_undeclared` | `h7/check_handler_missing` | plugin | warn | author | no | message |
| `h7/key_reserved` | `h7/check_key_reserved` | plugin | warn | author | no | message |
| `h7/mode_reserved` | `h7/check_mode_reserved` | plugin | warn | author | no | message |
| `h7/binding_differs` | `h7/check_binding_differs` | plugin | warn | author | no | message |
| `h7/docs` | `h7/check_docs` | plugin | error | author | no | message |
| `h7/types` | `h7/check_types` | plugin | error | author | no | message |
| `h7/style` | `h7/check_style` | plugin | error | author | no | message |
| `h7/lint` | `h7/check_lint` | plugin | error | author | no | message |
| `h7/exports_types` | `h7/check_exports_types` | plugin | warn | author | no | message |

#### `plugin`, 0.5 `Net` codes (deprecated now, retired at 0.7.0; today in `net05.rs` (0.5 `Net` API))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/net_host_denied` | deprecated; net_host_not_allowed | grant | error | author | no | message |
| `h7/net_timeout` | deprecated; net_failed | network | error | none | yes | message |
| `h7/net_too_large` | deprecated; net_failed | limit | error | author | no | message |
| `h7/perm_denied` | deprecated; net_host_not_allowed | grant | error | author | no | message |

#### `thread` (prefix thread_; today in `h7_threads::codes`, `thread.toml`, `threads.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/thread_not_created` | same | state | error | person | no | message |
| `h7/thread_bad_message` | same | h7 | error | h7 | no | title |
| `h7/thread_session_failed` | same | backend | error | person | yes | message |
| `h7/thread_state` | same | h7 | error | h7 | no | title |
| `h7/thread_cool_failed` | same | h7 | warn | h7 | auto | message |
| `h7/thread_grant_failed` | same | h7 | error | h7 | no | message |
| `h7/approval_denied` | same | grant | info | person | no | message |
| `h7/approval_timed_out` | same | grant | warn | person | no | message |
| `h7/rule_invalid` | same | input | error | person | no | message |
| `h7/rule_save_failed` | same | setup | error | person | yes | message |
| `h7/spawn_refused` | same | grant | error | person | no | message |
| `h7/hot_over_budget` | same | limit | warn | person | auto | message |
| `h7/keeper_lagging` | same | info | info | none | no | log |
| `h7/keeper_restarted` | same | h7 | warn | h7 | auto | message |
| `h7/store_trouble` | same | setup | error | person | auto | message |
| `h7/thread_no_reply` | same | transient | warn | none | yes | message |
| `h7/grant_wider` | same | grant | error | author | no | message |
| `h7/thread_closed` | same | state | error | person | no | message |
| `h7/thread_exists` | same | state | error | person | no | message |
| `h7/thread_cannot_fork` | same | state | error | person | no | message |
| `h7/thread_queue_full` | same | limit | warn | person | yes | message |
| `h7/thread_queue_changed` | same | state | warn | none | yes | message |
| `h7/thread_no_request` | same | state | error | person | no | message |
| `h7/threads_not_found` | same | state | error | person | no | message |
| `h7/threads_bad_cwd` | same | input | error | person | no | message |
| `h7/threads_bad_position` | same | state | warn | author | yes | message |

#### each service (prefix `<service key>_`; today in `server/services/schema/*.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/activity_bad_app_id` | same | input | error | person | no | message |
| `h7/approvals_bad_rule` | same | input | error | person | no | message |
| `h7/backends_unknown` | same | state | error | person | no | message |
| `h7/backends_no_helper` | same | setup | error | person | no | message |
| `h7/catalog_unknown_option` | same | state | error | person | no | message |
| `h7/catalog_bad_value` | same | input | error | person | no | message |
| `h7/catalog_disabled` | same | state | warn | person | no | message |
| `h7/command_unknown` | same | input | error | person | no | message |
| `h7/command_usage` | same | input | error | person | no | message |
| `h7/command_log_unreadable` | same | setup | error | person | no | message |
| `h7/command_failed` | same | transient | error | none | yes | message |
| `h7/command_threads_busy` | same | state | warn | person | yes | message |
| `h7/exec_not_allowed` | same | grant | error | person | no | message |
| `h7/exec_not_found` | same | setup | error | person | no | message |
| `h7/exec_timed_out` | same | limit | error | person | no | message |
| `h7/files_not_found` | same | state | error | person | no | message |
| `h7/files_is_dir` | same | input | error | person | no | message |
| `h7/files_not_text` | same | input | error | person | no | message |
| `h7/files_too_large` | same | limit | error | person | no | message |
| `h7/files_io` | same | setup | error | person | yes | message |
| `h7/git_failed` | same | state | error | person | no | message |
| `h7/git_not_repo` | same | input | error | person | no | message |
| `h7/git_missing` | same | setup | error | person | no | message |
| `h7/history_unknown_backend` | same | state | error | person | no | message |
| `h7/history_not_found` | same | state | error | person | no | message |
| `h7/history_failed` | same | setup | error | person | yes | message |
| `h7/net_host_not_allowed` | same | grant | error | person | no | message |
| `h7/net_private_address` | same | grant | error | person | no | message |
| `h7/net_bad_url` | same | input | error | person | no | message |
| `h7/net_failed` | same | network | error | none | yes | message |
| `h7/notices_bad_notice` | same | input | error | author | no | message |
| `h7/notify_failed` | same | setup | warn | person | no | message |
| `h7/notify_bad_urgency` | same | input | error | author | no | message |
| `h7/search_failed` | same | h7 | error | h7 | yes | message |
| `h7/secrets_bad_name` | same | input | error | person | no | message |
| `h7/secrets_failed` | same | setup | error | person | no | message |
| `h7/storage_no_owner` | same | input | error | author | no | message |
| `h7/storage_quota` | same | limit | error | author | no | message |
| `h7/storage_bad_key` | same | input | error | author | no | message |
| `h7/tools_bad_tool` | same | input | error | author | no | message |
| `h7/tools_taken` | same | state | error | author | no | message |
| `h7/tools_unknown` | same | state | error | person | no | message |
| `h7/tools_failed` | same | plugin | error | author | no | message |
| `h7/usage_failed` | same | setup | warn | person | yes | message |
| `h7/workspace_not_a_folder` | same | input | error | person | no | message |
| `h7/workspace_name_taken` | same | state | error | person | no | message |

#### `registry` (prefix registry_; today in `h7_errors::BUILTIN`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/signature` | `h7/registry_signature` | grant | error | h7 | yes | message |

#### `sdk` (prefix sdk_; today in `sdk/ts/src/errors.ts` (`SDK_ERRORS`))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/sdk_bad_address` | same | input | error | h7 | no | message |
| `h7/sdk_decode` | same | setup | error | person | no | message |
| `h7/sdk_bad_frame` | same | h7 | error | h7 | yes | message |
| `h7/sdk_frame_too_large` | same | limit | error | h7 | no | message |
| `h7/sdk_handshake` | same | network | error | none | yes | message |
| `h7/sdk_refused` | same | grant | error | person | no | message |
| `h7/sdk_protocol` | same | setup | error | person | no | message |
| `h7/sdk_spoofed` | same | grant | error | h7 | no | log |
| `h7/sdk_timeout` | same | transient | error | none | yes | message |
| `h7/sdk_closed` | same | network | error | none | yes | message |
| `h7/sdk_reconnected` | same | transient | info | none | auto | log |
| `h7/sdk_not_attached` | same | transient | warn | none | auto | message |
| `h7/sdk_key` | same | setup | error | person | no | message |
| `h7/sdk_wrong_server` | same | setup | error | person | no | message |
| `h7/sdk_node_key` | same | setup | error | person | no | message |
| `h7/sdk_not_plugin_action` | same | input | error | h7 | no | message |

#### `client` (prefix client_; today in `clients/tui`, `clients/desktop` (hand constants))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/tui_unbound` | `h7/client_unbound` | h7 | error | h7 | no | message |
| `h7/desktop_unbound` | `h7/client_unbound` | h7 | error | h7 | no | message |
| `h7/tui_no_address_of` | `h7/client_no_address` | h7 | error | h7 | no | message |
| `h7/desktop_no_address_of` | `h7/client_no_address` | h7 | error | h7 | no | message |
| `h7/client_unpaired` | removed: matched in three places, raised nowhere | h7 | error | h7 | no | message |

#### `gen` (prefix gen_; today in `h7::gen::*` miette codes (second namespace))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7::gen::io` | `h7/gen_io` | setup | error | h7 | no | message |
| `h7::gen::toml` | `h7/gen_toml` | input | error | h7 | no | message |
| `h7::gen::schema` | `h7/gen_schema` | input | error | h7 | no | message |
| `h7::gen::proto` | `h7/gen_proto` | h7 | error | h7 | no | message |
| `h7::gen::rust` | `h7/gen_rust` | h7 | error | h7 | no | message |
| `h7::gen::lock` | `h7/gen_lock` | input | error | h7 | no | message |
| `h7::gen::stale` | `h7/gen_stale` | input | error | h7 | no | message |

#### `codec` (prefix codec_; today in `h7::services::*` miette codes (second namespace))

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7::services::descriptors` | `h7/codec_descriptors` | h7 | error | h7 | no | message |
| `h7::services::unknown_message` | `h7/codec_unknown_message` | input | error | author | no | message |
| `h7::services::bad_payload` | `h7/codec_bad_payload` | input | error | author | no | message |

#### `pkg` (prefix pkg_; today in `packaging/h7pkg`, `core_errors.toml`)

| Code today | New code | Class | Sev | Fixer | Retry | Show |
|---|---|---|---|---|---|---|
| `h7/txn_recovered` | `h7/pkg_txn_recovered` | setup | warn | person | no | message |

#### 0.5 API codes (retired at 0.6.0; named today only in `docs/plugins` and `devtools/docs/types/h7*.d.luau`)

These codes are not raised by 0.6. They enter `errors.lock` as `retired = "0.6.0"` (7.4), so `h7 explain` answers for them, L7 accepts them in the 0.5 docs, and no new code may reuse their names. They have no class, because nothing raises them.

| Code | Replaced by | Named in |
|---|---|---|
| `h7/agents_denied` | `h7/tool_not_granted` | `agents.md`, `h7.d.luau` |
| `h7/bus_rate` | none | `api.md` |
| `h7/bus_too_deep` | none | `api.md` |
| `h7/bus_too_large` | none | `api.md` |
| `h7/deadline_exceeded` | none | `tasks.md`, `shared.md`, `h7.d.luau` |
| `h7/exec_denied` | `h7/exec_not_allowed` | `exec.md`, `h7.d.luau` |
| `h7/exec_timeout` | `h7/exec_timed_out` | `exec.md`, `testing.md`, `h7.d.luau` |
| `h7/fs_denied` | `h7/tool_not_granted` | `fs.md`, `testing.md`, `h7.d.luau` |
| `h7/git_branch_exists` | `h7/git_failed` | `git.md`, `h7.d.luau` |
| `h7/git_denied` | `h7/tool_not_granted` | `git.md`, `h7.d.luau` |
| `h7/git_dirty` | `h7/git_failed` | `testing.md`, `h7-test.d.luau` |
| `h7/git_unmerged` | `h7/git_failed` | `git.md`, `h7.d.luau` |
| `h7/grant_unknown` | `h7/grant_unknown_ref` | `plugins.md`, `testing.md`, `h7.d.luau` |
| `h7/model_failed` | none | `model.md`, `testing.md`, `h7.d.luau` |
| `h7/model_invalid` | none | `model.md`, `testing.md`, `h7.d.luau` |
| `h7/model_timeout` | none | `model.md`, `testing.md`, `h7.d.luau` |
| `h7/not_found` | none | `history.md`, `testing.md`, `h7.d.luau` |
| `h7/perm_pending` | none | `api.md` |
| `h7/prompt_full` | none | `prompt.md`, `h7.d.luau` |
| `h7/setting_secret` | none | `plugins.md`, `h7.d.luau` |
| `h7/store_no_chat` | none | `storage.md`, `first-plugin.md`, `h7.d.luau` |
| `h7/store_off` | none | `storage.md`, `h7.d.luau` |
| `h7/store_quota` | `h7/storage_quota` | `storage.md`, `api.md`, `h7.d.luau` |
| `h7/store_schema` | none | `storage.md`, `h7.d.luau` |
| `h7/store_unserializable` | none | `api.md` |
| `h7/theme_contrast` | none | `theme.md`, `h7.d.luau` |
| `h7/theme_incomplete` | none | `theme.md`, `h7.d.luau` |
| `h7/tool_output` | none | `tools.md`, `testing.md`, `h7.d.luau` |
| `h7/tool_schema` | none | `tools.md`, `h7.d.luau` |
