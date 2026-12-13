# h7-plugins: the default plugin registry

This folder is the plugin index, plus the source of plugins kept in this
repository. Each file under `plugins/` points at a plugin, pinned to an exact
commit and checksum: in its own git repository, or under
`plugins-source/<name>/` here.
H7 never embeds this folder and installs nothing from it unless a user runs
`h7 plugin install <name>`. The first-party plugins under `plugins-source/`
follow the same rule: the binary ships none of them, none is installed by
default, and each is an optional install from its index entry.

H7 fetches only this folder (a shallow, sparse clone) when a user runs
`h7 registry update`. The repository is public.

## Layout

```
h7-plugins/
  registry.toml          format = 1
  plugins/<name>.toml    one file per plugin; <name> is the plugin's name
  plugins-source/<name>/ source of a plugin kept in this repository
```

## An entry

```toml
name = "hello"                      # ^[a-z0-9][a-z0-9_-]{0,31}$, same as the file name
description = "Says hello"
source = "https://github.com/someone/h7-hello.git"   # git URL (https, ssh, git or file)
path = ""                           # folder of the plugin inside the source repo; "" = root

[[versions]]
version = "1.0.0"                   # MAJOR.MINOR.PATCH
commit = "<full commit id>"         # exact, 40 or 64 lowercase hex characters
sha256 = "<64 lowercase hex>"       # h7 tree checksum of the plugin folder at that commit
min_h7 = "0.1.0"                    # oldest h7 that can run it
[versions.permissions]              # exactly what plugin.toml asks for at that commit
exec = ["git"]
fs_read = ["{project}"]
```

Add versions by appending `[[versions]]` tables; never edit a published one.

`h7 registry entry <name> <source> <commit> --version <v> [--path <dir>]`
fetches the commit, computes `sha256`, reads `plugin.toml` and prints a
complete entry to paste here.

## The checksum

SHA-256 over `h7-tree-v1` and a NUL byte, then for each regular file of the
plugin folder in ascending byte order of its path (UTF-8, `/`-separated,
relative to the plugin folder): the path, a NUL byte, the size as an 8-byte
big-endian number, the content. Lowercase hex. Read from git objects, so
line-ending settings cannot change it. Symlinks, submodules and a root file
named `.h7-installed` are refused.
