# approvals

## 0.5.0

- Ported to the plugin API v2 (schema 3): `Approvals:Narrow` and live
  settings. Lists set or emptied while H7 runs take effect at once.
- Patterns match the call's subjects as H7 gives them for every backend,
  so they work for Codex and ACP tools as well as Claude's. The policy is
  unchanged.
- `offer_scopes` only narrows what H7 offers; it never adds a scope.
- New: a gutter mark on the tool rows it turned into Ask (`!`) or Deny
  (`×`); Enter on the row in transcript mode says which pattern matched.
