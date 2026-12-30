---
title: Quality tiers
order: 8
description: Bronze, silver and gold: what each plugin version is checked for, and how to reach the next tier.
---

Each version in the library has a quality tier: bronze, silver or gold. The registry works it out from checks when it builds the index. Nobody fills in a form, and no reviewer hands it out. The index records it with each version as `quality`, for the library and the trust card.

A quality tier is not the same as Official, Verified or Community. Those say who stands behind a plugin ([Publishing](publishing.md)). The quality tier says what a version was checked for.

## The tiers

| Tier | Needs |
| --- | --- |
| Bronze | specs and docs |
| Silver | bronze, and `health()`, typed exports and minimal scopes |
| Gold | silver, and a green compat check |

A version that misses a bronze check has no tier. Every tier needs all the checks of the tiers below it.

## The checks

| Check | Passes when |
| --- | --- |
| Specs | the plugin has at least one `tests/*.spec.luau`, and the specs passed on at least one H7 the compat matrix ran them on |
| Docs | `README.md` mentions every setting, key action, command and tool in `plugin.toml` |
| Health | the plugin has `src/health.luau` |
| Exports | the plugin has no `[exports]`, or its `src/exports.luau` declares `export type Exports` |
| Scopes | each scope in `[services]` is needed by a call or a value the code uses |
| Compat | the specs passed on the newest H7 release the compat matrix ran them on |

The compat matrix runs every library plugin's specs each week against the last three H7 releases and the current development build. A new version is at most silver until the matrix has run its specs.

### Minimal scopes

A scope is needed when the code calls or reads something that asks for it. If your plugin only reads git status, it needs `git` `read`, not `write`:

```toml
[services]
git = { version = "^1.0", scopes = ["read"], why = "shows each thread's branch" }
```

What counts:

- calls and values on a service handle (`Git:AddWorktree`, `Sessions.All`);
- methods and values of a `Session` or a `Window` that need a scope (`session:SetMode`), and reading a `.Session`;
- a `[load] on` event trigger (`event:Sessions.TurnEnded`).

Specs, comments and text in strings do not count. A call that needs a scope only for some values counts as needing it, because the value can come at run time: `session:SetMode(mode)` keeps `sessions` `bypass`.

## See your tier

Run the checks on your folder before you publish:

```
python devtools/registry/quality.py plugins/my-plugin
```

It prints the tier and the checks the plugin misses, and names any scope no code needs:

```
my-plugin 1.2.0: bronze (misses health, scopes, compat)
  scopes: no code needs git write
```

Add `--compat compat.json` to use a compat matrix you have. Without it, the compat check fails, so the best you see is silver.
