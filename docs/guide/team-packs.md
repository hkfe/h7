---
title: Team packs
order: 5
description: The plugins and approval rules a repo proposes for everyone who works in it, once you accept them.
---

## What a pack is

A repo can propose a team pack: the plugins its people use, at fixed
versions, and approval rules that deny or ask about some tool calls. It
lives in two files under the repo's `.h7` folder:

- `.h7/plugins.lock`: each plugin with its exact version and the sha256
  of its registry build;
- `.h7/config.toml`: an `[approvals]` table of deny and ask rules, next to
  the folder's `[settings]` ([Settings](settings.md)).

```toml
# .h7/plugins.lock
[plugins.review]
version = "1.2.0"
sha256 = "9f2c...e41a"   # the registry build's sha256, 64 hex digits
```

```toml
# .h7/config.toml
[approvals]
deny = ["run(git push --force*)", "edit(**/.env)"]
ask = ["run(npm publish*)", "web"]
```

## Accepting a pack

The files came with the clone, so H7 does not trust them. The first time
a chat opens in the repo, H7 shows one list: each plugin to install, each
rule, and each folder setting. Pick the parts to use: all, some or none.
Until you answer, nothing installs and no rule applies.

- An accepted plugin installs as any install does: H7 asks again, with
  its trust card, before anything is placed. It installs only if the
  registry's build of that version has the sha256 the pack names. If it
  does not install (the registry could not be reached, say), H7 tries
  again the next time a chat opens in the repo. If you say no at that
  install question, H7 keeps it as a no for the pack.
- A plugin already installed shows the trust card of the copy you have.
- A plugin already installed at the pack's version shows greyed as
  installed. A plugin of your own with the same name (a dev folder, or one
  you placed by hand) is never replaced.
- An accepted rule applies to every chat in the repo, on every backend.
- When nothing in a pack can apply (say it has only an `allow` list), H7
  opens no list and shows a notice for each part, with why.

H7 keeps your answer in `<home>/trusted-folders.toml`, by repo, with the
folder's settings. When the pack changes (a new version in the lock, a
new rule), H7 asks again and lists only what changed; a part you said no
to is not asked again while it stays the same. To stop using what you
accepted, remove the repo's entry from `trusted-folders.toml`; the next
chat in the repo asks again. H7 never writes the repo's files.

## Rules

A pack can only narrow what H7 allows. Its rules are deny and ask rules,
tried with your other rules before any plugin's check: a deny wins, and
an ask wins over a pass. An `allow` list in a pack is shown greyed and
never applied.

A rule names what a call does, not what one backend calls its tool, so
it holds after a chat moves from Claude to Codex:

| Rule | Matches |
| --- | --- |
| `run(git push*)` | a command that matches the pattern |
| `edit(**/.env)`, `create(**/.env)` | a change to, or a new, file that matches |
| `look(**/secrets/**)` | a read of a file that matches |
| `web`, `agent`, `plan`, `mcp`, `other` | every call of that kind |
| `github.create_issue`, `github.*` | an H7 plugin tool |

A rule with a backend's tool name (`Bash(x)`, `Edit(x)`) is shown greyed
in a pack: write it in the kind form.
