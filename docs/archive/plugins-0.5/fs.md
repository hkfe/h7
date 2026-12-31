# Fs

Uses files on your computer

Files under the paths plugin.toml lists, less the ones below. Paths
are compared after resolving . and .. and symlinks: the check runs on
the real path of the deepest parent that exists, with the rest of the
path added to it. Names are compared ignoring case on Windows
and macOS, so .Claude/ and .GIT are the same as .claude/ and .git. On
Windows a name ending in a dot or a space, or a ':' anywhere after the
drive (an alternate stream), fails with h7/fs_denied; an 8.3 short name
(PROGRA~1) is resolved to its long name before the check.

On Windows a network share (\\\\server\\share\\...), a device path (\\\\?\\,
\\\\.\\) or a drive-relative path (C:x) fails with h7/fs_denied, decided
from the text before any file call: resolving such a path would connect
to that computer with the user's credentials. The one exception is a
path under a $workspace folder that is itself such a path.

$workspace is every folder a thread runs in, and below. A thread folder
that is the user's home or holds it (C:\\Users, a drive root, /) adds
nothing to $workspace for a plugin whose tier may not use $home (spec
9.2; Community): that would reach ~/.ssh, the shell profiles and the
Startup folder, which the list below does not cover. Git and Workspace
use this same $workspace. For such a plugin an absolute path it declares
that is the user's home or holds it covers nothing either, and $home is
refused at install (and left out of its grant).

$data is <home>/plugin-data/<name>/files: Storage keeps store.json and
its purge markers one level up, out of Fs's reach, so Fs cannot get
around Storage's quota or schema. Fs files do not count against the
[storage] quota.

Read, Exists and List never look, whatever read lists, at files that
hold other plugins' data, chats or sign-ins (Exists gives false, Read
and List nil; Fs:Write is refused there too):

- H7's home (<home>: secrets.toml, run/, other plugins' plugin-data), except the plugin's own $data;
- each backend's chat history and sign-in files: claude's ~/.claude/projects/, ~/.claude/.credentials.json and ~/.claude.json (or the same under CLAUDE_CONFIG_DIR when it is set); codex's ~/.codex/sessions/ and ~/.codex/auth.json (or under CODEX_HOME).

Chats are read through History (powerful), not through Fs.

Write never writes, whatever write lists, to a path that would get a
plugin past the approval gate (spec 9.4) or run code later:

- H7's home (<home>, config.toml with its [approvals] allow list), except the plugin's own $data;
- a .claude/ folder, in any folder or in the user's home (claude reads its allow rules there before H7's gate sees a call);
- the user's ~/.claude.json (its mcpServers start programs) and, when CLAUDE_CONFIG_DIR is set, anything under that folder;
- a folder's .h7/;
- a folder's .mcp.json (claude loads its servers, which start programs, on its next launch in a trusted folder);
- any path with a .git part, file or folder, at any depth (a linked worktree's .git file, a submodule's .git, .git/modules/<n>/config): a redirected gitdir's config runs code on the next git status;
- the global git config: ~/.gitconfig, and git/config under XDG_CONFIG_HOME (default ~/.config).

Those writes fail with h7/fs_denied.

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Parameters

| Parameter | Lists | Required | Values | Notes |
|---|---|---|---|---|
| `read` | paths | no |  | `$home`: official, verified and unverified plugins only |
| `write` | paths | no |  | `$home`: official, verified and unverified plugins only |

## Fs

### `Fs:Read`

```luau
function Read(self, path: string): string?
```

A UTF-8 file of at most 1 MiB, or nil (also outside read and on the paths the header refuses).

Since 2.0. Needs `read`.

### `Fs:Exists`

```luau
function Exists(self, path: string): boolean
```

Whether a file or folder is there. False outside read and on the paths the header refuses.

Since 2.0. Needs `read`.

### `Fs:List`

```luau
function List(self, dir: string): {DirEntry}?
```

A folder's entries, sorted by name, or nil: no such folder, outside read, or on the paths the header refuses. A link is listed as itself, not followed (Dir false). Size is 0 for a folder.

Since 2.0. Needs `read`.

### `Fs:Write`

```luau
function Write(self, path: string, text: string): (boolean, H7Error?)
```

Atomic: the old file stays if the disk is full. Fails with h7/fs_denied outside write, and on the paths the header lists.

Since 2.0. Needs `write`.

### `Fs:Join`

```luau
function Join(self, dir: string, path: string): string
```

path joined onto dir; an absolute path replaces dir. A pure path helper: no file is touched and no permission is checked.

Since 2.0.

### `Fs:Parent`

```luau
function Parent(self, path: string): string?
```

The folder that holds path, or nil for a root or a bare name. A pure path helper: no file is touched and no permission is checked.

Since 2.0.

## Types

### `DirEntry`

```luau
export type DirEntry = { Name: string, Dir: boolean, Size: number }
```

Since 2.0.
