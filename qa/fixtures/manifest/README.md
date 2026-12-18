# Manifest fixtures

Each `<case>.toml` is a `plugin.toml`, and `<case>.expected.json` says what
the manifest validator must make of it. Validators in every language run
all of them.

The `api-*` cases check the keys decided in
[`docs/plugins/contract.md`](../../../docs/plugins/contract.md): network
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
