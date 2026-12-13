# Profiles and registry

> **Mostly coming in v0.** Only the profile folder itself works today: when
> `<home>/profile/` exists, H7 reads `config.toml` and `plugins/` from it
> (see [The profile folder](configuration.md#the-profile-folder)). The
> `h7 profile`, `h7 registry` and `h7 plugin install` commands, `plugins.lock`
> and `registries.toml` below are the planned design, not merged yet.

## Profiles

A profile is the shareable part of your H7 home, kept in a git repository so
the same setup follows you from machine to machine.

```text
<home>/
  profile/                 a git repository (optional)
    config.toml            settings
    plugins/               your plugins
    plugins.lock           exact versions of installed plugins
    registries.toml        where plugins come from
  plugins.json             machine-only: approvals and disabled plugins
  sessions/ logs/ cache/   machine-only
```

- With a `profile/` directory, H7 reads `config.toml` and `plugins/` from it;
  without one, from the home. This part works today.
- **Machine-only state never enters the profile**: sessions, logs, memory,
  caches and, above all, plugin approvals. Every machine approves plugin
  permissions for itself.

| Command | What it does |
|---|---|
| `h7 profile init` | Turn the current home's shareable files into a profile repository. |
| `h7 profile clone <url>` | Use an existing profile on this machine. |
| `h7 profile pull` | Fetch changes; reports lockfile changes, installs nothing by itself. |
| `h7 profile push` | Publish your changes. |
| `h7 profile status` | What changed. |

H7 runs your system `git` (or `$H7_GIT`) and never stores credentials.

## Plugin registry

A registry is a git repository of index files, one per plugin, each listing
versions pinned to a commit and a SHA-256 of the plugin's files.

```toml
# <registry>/plugins/hello.toml
name = "hello"
description = "Says hello"
source = "https://example.invalid/hello.git"

[[versions]]
version = "1.0.0"
commit = "<commit id>"
sha256 = "<checksum of the plugin tree>"
min_h7 = "0.1.0"

[versions.permissions]
exec = ["git"]
```

| Command | What it does |
|---|---|
| `h7 registry add <name> <url> [--path P] [--branch B]` | Add a registry. |
| `h7 registry list`, `remove`, `update` | Manage registries; `update` fetches their indexes. |
| `h7 plugin search <text>` | Search the cached indexes. |
| `h7 plugin install <name>[@version]` | Fetch, verify the checksum, record it in `plugins.lock`, and ask you to approve its permissions. |
| `h7 plugin update [name]`, `remove <name>` | Change what is installed. |
| `h7 plugin sync` | Install exactly what `plugins.lock` lists, for example after `h7 profile pull`. |

Rules the design holds to:

- **Nothing installs or updates automatically.** Only a command you type
  runs git; the server never fetches.
- **Every tree is verified** against its checksum before it is used.
- **Every permission is approved again on each machine.**
- **H7 ships no plugins.** The default registry lists optional first-party
  plugins; none is installed until you run `h7 plugin install <name>`.
