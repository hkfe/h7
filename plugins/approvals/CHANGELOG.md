# approvals

## 0.10.0

- New setting `deny_push_after_failed_tests`, off by default: denies a `git push` while the last test run in the same thread failed, on every backend. It is a `tool.check` handler and reads the thread's tool calls and results (`threads`), so H7 asks for the hook permission the first time this version runs. A test run you declined does not count, nor does a failed one a stop cut short.

## 0.9.0

- Teaches rules by tool kind, which hold on every backend: `run(git push*)`, `edit(**/.env)`, `create(...)`, `look(...)`, `web`, and `<plugin>.<tool>` for a plugin's tools. H7 reads the old names as kinds (`Bash(x)` as `run(x)`, `Write(x)` and `Edit(x)` as `edit(x)` plus `create(x)`, `Read(x)` as `look(x)`), so existing lists keep working, on every backend. Any other tool name matches only that name, and H7 says so once.

## 0.8.0

- Plugin API 3 (`schema = 4`): needs H7 0.6.0 or newer (`[h7] min`).

## 0.7.0

- Lists the scopes its calls need: `approvals` `write`. H7 0.6 grants a scope that is not basic only when the plugin lists it.

## 0.6.0

- Runs on H7 0.6: each deny and ask entry is a rule of the Approvals service, which H7's gate applies itself. The plugin no longer answers each approval.
- Removed: `offer_scopes` (0.6 has no way for a plugin to limit "don't ask again"), and the `!` gutter mark with its toast.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: `Match.offer` takes and gives the scope names H7 offers; the gutter mark's local no longer shadows the deny list. No change in behaviour.

## 0.5.0

- Ported to the plugin API v2 (schema 3): `Approvals:Narrow` and live
  settings. Lists set or emptied while H7 runs take effect at once.
- Patterns match the call's subjects as H7 gives them for every backend,
  so they work for Codex and ACP tools as well as Claude's. The policy is
  unchanged.
- `offer_scopes` only narrows what H7 offers; it never adds a scope.
- A Codex file change (`Patch`) is checked as in 0.4.1: against Patch,
  Edit, MultiEdit and Write patterns, for each file it changes or moves one
  to, also read from the thread's folder; one whose files are not known is
  asked about when such a pattern has a glob. It reads the thread's folder,
  so it asks for `sessions` (read).
- New: a `!` in the gutter of the tool rows it turned into Ask (amber) or
  Deny (red); Enter on the row in transcript mode says which pattern matched.
