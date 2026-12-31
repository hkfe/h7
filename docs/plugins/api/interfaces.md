# Named interfaces

A named interface is a job H7 calls on whichever plugin does it best. H7
defines each one; plugins provide it or use it by name and version.

| Interface | Version | Kind | What the provider gives |
|---|---|---|---|
| `picker` | 1.0 | mount | A mount named `picker` that draws pick and multi asks |

H7 defines no export interface yet.

Each interface's types are in
`server/plugins/interfaces/<name>/<major>.d.luau`.

## Providing one

```toml
[provides]
picker = "1.0"
```

The version is `<major>.<minor>`. H7 must define that major, at that
minor or a newer one. `h7 plugin check` then asks for what the interface
needs:

- a **mount interface** (`picker`): the code makes the mount it names,
  `UI:Mount({ Id = "picker", ... })`;
- an **export interface**: `[exports]`, and an `Exports` type in
  `src/exports.luau` with every field of the interface's `Interface`
  type.

A mount id the check cannot read (one built at run time) is not judged.

## Using one

```toml
[uses]
picker = "^1.0"
```

The range must take a version H7 defines. For an export interface,
`Plugins:Interface(name)` returns the provider's exports, called as
`Plugins:Get` calls a dependency's: each field is a function that returns
a Future. It is refused with:

- `h7/dep_missing` when the interface is not under `[uses]`;
- `h7/plugin_export_missing` when no installed plugin provides it;
- `h7/plugin_export_version` when the provider's version is outside the
  range;
- `h7/bad_argument` for a mount interface, which has nothing to call.

## When several plugins provide one

The setting `interfaces/<name>` picks the one used. It is offered once a
second plugin provides the interface, with each provider as a choice. With
no value, the first provider by name is used. The others are listed in the
catalog's conflicts under the setting's id, so `/plugin` shows them.
