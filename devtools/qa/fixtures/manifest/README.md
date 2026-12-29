# Manifest fixtures

Each `<case>.toml` is a `plugin.toml`, and `<case>.expected.json` says what
the manifest validator must make of it. Validators in every language run
all of them.

The `api-*` cases check the keys decided in
[`docs/plugins/contract.md`](../../../../docs/plugins/contract.md): network
hosts, storage, exports, events, secret hosts and the hook permissions.

## `expected.json`

A valid manifest:

```json
{
  "valid": true,
  "normalized": { "storage.quota": 16777216 }
}
```

`normalized` maps a dotted key path (no part of these paths contains a
dot) to the value the validator must hold after normalizing: sizes in
bytes, hosts lowercased without a trailing dot, defaults filled in. Keys it
does not name are not checked.

An invalid manifest:

```json
{
  "valid": false,
  "problem": "h7/manifest_invalid",
  "key": ["storage", "quota"]
}
```

`problem` is the code of the reported problem and `key` the path of the
offending key, one array item per TOML key (so `"git.status"` stays one
item). A validator may report more problems, but one of them must match.

## The other cases

`v1-*`, `v2-*`, `v3-*` and the rest check the manifest itself (schema 1
read leniently, schemas 2 and 3 strictly). `v3-sample-*` are the
`plugin.toml` files of the 0.5.0 spec's sample plugins. Two additions to the format above:

- `"warnings": ["h7/name_legacy"]` on a valid case lists the codes of the
  warnings the validator must give, in order (none when it is absent).
- A case may be a folder, `<case>/`, instead of `<case>.toml`: the
  validator reads it as a plugin folder (its `plugin.toml`, or a stub from
  the `--!` header lines of its `.luau` files).

`server/plugins/host/tests/it/manifest_fixtures.rs` runs every case.
