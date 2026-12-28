# Plugin API v1 contract

**This is the contract of plugin API v1, for H7 0.4.** H7 0.5 does not load
v1 plugins. For the current system see the [manifest](manifest.md) and the
[API reference](api/index.md). This page stays because the code that reads
schema 1 and 2 manifests, `h7 plugin migrate` and their tests still follow
it. It is not on the site.

The plugin API additions (storage, network, exports, the event bus, hooks
into Claude), the plugin manifest v2 and the approvals layer are built in
parallel. This page is the one place where their shared names are decided.
When a design or a pull request disagrees with this page, this page wins;
change it here first, in its own pull request.

The manifest examples on this page are checked by the fixtures in
[`qa/fixtures/manifest/`](../../qa/fixtures/manifest/README.md) (the
`api-*` files). The manifest validator must accept every fixture marked
valid and refuse every fixture marked invalid, at the key it names.

## Decisions

| Topic | Decision |
|---|---|
| API version | `[h7] api = "^1.x"`, a semver range. There is no "API 2": every addition below is additive, so each is a **minor** bump of `h7_lua::API_VERSION`. The release pull request bumps it, not feature pull requests. Breaking removals wait for a future 2.0, with two exceptions: see [Hook permissions](#hook-permissions) and [Program names](#program-names). |
| Feature probing | `h7.api.version: string` and `h7.api.has(feature): boolean`. Feature names: `future`, `store`, `store.log`, `store.files`, `http`, `secret`, `bus`, `exports`, `claude.observe`, `narrow.pre_tool`, `intercept.tool_rewrite`, `intercept.prompt_rewrite`, `intercept.prompt_check`, `intercept.context`, `intercept.tool_after`, `intercept.turn_stop`, `chats`, `scrub`, `keys_for`. Each pull request that ships one adds its name to `FEATURES` in `server/h7-lua/src/api_version.rs`. |
| Error codes | `h7/<code>` for core, `<plugin>/<code>` for plugins, matching `^[a-z0-9-]+/[a-z0-9_]+$`. So the network error is `h7/net_host_denied`, not `net.host_denied`, and an approvals error is `approvals/none`, not `E_APPROVALS_NONE`. A plugin declares its codes as `[errors.<code>]`, where `<code>` matches `^[a-z0-9_]+$`; `h7.error("<code>")` prefixes the plugin's name. |
| Network permission | `[permissions] network = { hosts = [...], why = "..." }`, the same shape as `run`. Host matching is described below. |
| Storage keys | Schema 2: `[storage] quota = "16MB"`, `files = true`, `log_quota = "32MB"`. The validator accepts `[storage]`; it is not an unknown key. Schema 3 (plugin API v2) keeps only `quota` (at most 64 MiB) and declares named stores as `[storage.stores.<name>]`, with `scope`, `version`, `schema`, `record` and `inherit`; it refuses `files` and `log_quota`. See the [Storage reference](api/storage.md). |
| Secrets | A setting with `secret = true` may have `hosts = [...]`: the only hosts its value is ever sent to. The value lives in `<home>/secrets.toml`, never in `config.toml`. `h7.settings.<key>` for a secret setting returns a `Secret` handle, not a string. A plugin with no secret setting can use Secrets only to Redact and NamesIn, on the machine: the install prompt shows it with the basic services, and it needs no consent. In `h7 plugin test`, `Secrets:Get` raises `h7/bad_argument` for a key that is not a secret setting, as H7 does, and returns nil for one that is. |
| Exports keys | `[exports] provides = { "git.status" = "1.3.0" }` and `uses = { "git.status" = "^1" }`. |
| Bus events | `[events.<name>] doc = "...", payload = "<TypeName>"`, both optional. Emitting an event that is not declared still works. |
| Tool veto | One API: `h7.approvals.narrow(fn)` from the approvals layer. There is no separate `tool.check`. The hooks work only wires narrowers to Claude's `PreToolUse` as well. |
| Hooks config | `config.toml` gets `[hooks] enabled = false` and `order = ["a", "b"]`. Not `[claude]`: that key is already `claude = "<path>"`, and a table there would fail to load. |
| Reserved names | The manifest's reserved plugin names, plus `claude`, which is also the event prefix `claude.`. |

## Details the validator needs

These follow from the table and are what the fixtures check.

### Sizes

`quota` and `log_quota` are a string of digits followed by `B`, `KB`, `MB`
or `GB` (also `KiB`, `MiB`, `GiB`), or a bare integer of bytes. Every unit
is 1024-based: `"16MB"` is 16 777 216 bytes.

| Key | Default | Largest |
|---|---|---|
| `quota` | 1 MiB | 64 MiB |
| `log_quota` | 16 MiB | 256 MiB |

`files` is a boolean, `false` by default.

### Network hosts

Each entry of `hosts` is one of:

- a bare host, `api.github.com`: `https` on port 443 only;
- a subdomain wildcard, `*.example.com`: any subdomain, not `example.com`
  itself;
- a full origin, `http://localhost:8080` or `https://10.0.0.5:8443`: that
  scheme, host and port only. Loopback, private and IP-literal targets are
  reachable only through an entry of this form.

Hosts are compared lowercased, with a trailing dot removed. The validator
refuses `"*"`, an empty list, a path, query or user part
(`https://a.com/x`), a scheme other than `http` and `https`, and a wildcard
anywhere but the first label. `why` is optional, as it is for `run`.

### Secret settings

`hosts` is allowed only on a setting with `secret = true` and
`type = "string"`; elsewhere it is an error. Its entries follow the
network rules above, and each must also be reachable under
`[permissions] network`.

### Exports

Interface names match `^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$` (at least
two parts, such as `git.status`). In `provides` each value is a semver
version; in `uses` each value is a semver range.

### Events

`<name>` in `[events.<name>]` matches `^[a-z][a-z0-9_.-]*$` and is
published as `<plugin>.<name>`. Only `doc` and `payload` are allowed.

### Hook permissions

`[permissions]` gains `guard`, a reason string or `true`, like the other
permissions. A plugin that declares it must load eagerly: `[load] lazy =
true` together with it is an error, so a guard can never be missed because
it was not loaded yet. (Narrowers need no permission and are not covered by
this rule.) `context`, `prompt`, `alter` and `steer` are not
permissions: nothing in H7 backed them, so a manifest that asks for one is
refused. The planned v2 replacements are Prompt context chips and
`Session:Steer`. This is a deliberate exception to the rule that breaking
removals wait for 2.0: v0.4.0 accepted these four names, but they never
granted a runtime capability (their only effect was to forbid `lazy =
true`). If your plugin declares any of them, delete them from the manifest
and from the script's `--! permissions:` header, or H7 warns with
`h7/header_mismatch`.

### Program names

A program `h7.run` may run, in `--! run:`, a schema-1 `run = [...]` or
`[permissions] run`, is a bare name that starts with a letter, digit or
`_`. v0.4.0 also took a name that starts with `-` (such as `-helper`),
which a program can read as an option. This is a deliberate exception to
the rule that breaking removals wait for 2.0, and `h7.run` now refuses
such a name:

- Schema 1 (`--! run:` or `run = [...]`): the name is left out, with a
  warning from `h7 plugin check` and a notice when the plugin loads.
- Schema 2 (`[permissions] run`): the name is an error, so H7 refuses
  the manifest and does not load the plugin.

Rename the program, or run it through a wrapper with a bare name.

The names on a `--!` line are split on commas and ASCII whitespace only.
v0.4.0 also trimmed other Unicode whitespace from each name, so
`git` followed by an ideographic space (U+3000) was `git`. Now that
space stays part of the name, which is then not a bare program name and
is left out. Use plain spaces or commas between names.
