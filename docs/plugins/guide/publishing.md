---
title: Publishing
order: 4
description: Put a plugin in the library: the pull request, the gates, review, versions and signing.
---

Every plugin in the library, H7's own and everyone else's, lives in the [hkfe/h7](https://github.com/hkfe/h7) repository under `plugins/<name>/`. Publishing is a pull request that adds or changes that folder. There is no separate registry to sign up for.

## Before you publish

Run what CI will run:

```
h7 plugin check
h7 plugin test
```

Then make sure that:

- `README.md` says what the plugin does and mentions every command, key action and setting;
- `CHANGELOG.md` has an entry for the manifest's `version`;
- a plugin that draws UI has at least one screenshot in `assets/` (PNG or GIF, 2 MiB each, 8 MiB in all). Take one by hand in `h7 plugin play`: `h7 plugin play --record` is not available in 0.5.0.

## Open the pull request

`h7 plugin publish` needs [gh](https://cli.github.com), signed in, and a clean clone of [hkfe/h7](https://github.com/hkfe/h7) (`git clone https://github.com/hkfe/h7`). From your plugin's folder:

```
h7 plugin publish --repo ~/src/h7
```

`--repo` names that clone. This builds your plugin, forks `hkfe/h7` with `gh`, copies your folder to `plugins/<name>/` on a new branch, pushes it to your fork and opens the pull request. Run again for the same version, it updates that pull request. To see what it would do without publishing anything, run `h7 plugin publish --dry-run` (`--out <dir>` picks where): it writes the build and its index entry, and prints each step a publish runs. You can also make the same pull request by hand.

## The gates

CI runs these on every pull request that touches `plugins/<name>/`, for each changed plugin. All of them must pass:

| Gate | What it needs |
| --- | --- |
| Check | `h7 plugin check` passes |
| Tests | `h7 plugin test` passes headless with at least one spec, within 120 seconds |
| Docs and screenshots | the README covers commands, actions and settings; a UI plugin has a screenshot |
| Version and changelog | the version is higher than the last one published, and the changelog has it |
| Review | a maintainer approves the first publish and any new service, scope, parameter value or hook point |

A pull request that touches only `plugins/` runs these gates and skips H7's own build and tests.

## Versions

Plugins use semantic versions, and the gate holds you to them:

- a sensitive addition needs a major bump (below 1.0, a minor one): a new scope marked sensitive or asked at install, a new `net` host or program your grant holds, a new path outside your plugin's own `$data`, or a new hook point;
- any other change to services, scopes, their parameters or hook points needs at least a minor bump;
- H7 works out the same difference on update. An update with a sensitive addition asks the user about only what it adds. One without installs with no prompt and lists what changed in the plugin's log. What a version drops is listed, never asked.

`[h7] min` and each `[services]` range say which H7 a version needs. A version whose service ranges the latest stable H7 cannot meet waits as "waits for H7 x.y" until that release.

## API levels

Each call is `stable`, `proposed` or `internal`, and the API reference marks the ones that are not stable.

- A `proposed` call works only while the plugin runs from a dev folder (listed under `[plugins] dev` in `config.toml`). `h7 plugin check` warns about it, and the gate refuses a plugin that uses one.
- An `internal` call works only for the plugins the schema names. For any other plugin, `h7 plugin check` fails and the call is refused.
- A call marked `@since 3.x` is newer than plugin API 3.0. `h7 plugin check` fails when `[h7] min` names an H7 older than the first one that has it; the problem names the release to set.

To deprecate one of your own exports, call `h7:Deprecate(name, use, removal)` first thing in it. It logs one warning per caller, naming what to use instead (`nil` for nothing) and the version that removes it:

```luau-fragment
Plugins:Export({
  New = New,
  Old = function(...)
    h7:Deprecate("Old", "New", "2.0")
    return New(...)
  end,
})
```

## After the merge

When the pull request merges, CI builds the plugin's tarball, signs it, and adds it to the signed index that H7 downloads. It shows in the library at [h7.adam.lol/plugins](https://h7.adam.lol/plugins) and in `/plugins` → Browse within minutes. Plugin updates do not wait for an H7 release.

Your GitHub account is listed as the owner of `plugins/<name>/` in `.github/CODEOWNERS`, so later changes to it need your approval.

## Tiers

| Tier | Who |
| --- | --- |
| Official | H7's own plugins |
| Verified | a community plugin a maintainer has reviewed; checked again when it adds a service or scope |
| Community | any other plugin in the library |
| Unverified | a folder loaded from `[plugins] dev`; never in the library |

A higher tier wins a key or row conflict with a lower one.
