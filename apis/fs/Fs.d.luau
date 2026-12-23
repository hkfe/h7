--!strict

--- @since 2.0
export type DirEntry = { Name: string, Dir: boolean, Size: number }

--- Files under the paths plugin.toml lists in `[services] fs` (`read` and
--- `write`), less the ones listed below.
---
--- A declared path is absolute or starts with a token:
---
--- - `$workspace`: every folder a thread runs in, and below. Git and Workspace use this same `$workspace`.
--- - `$data`: the plugin's own folder, `<home>/plugin-data/<name>/files`. Storage keeps store.json and its purge markers one level up, out of Fs's reach, so Fs cannot get around Storage's quota or schema. Fs files do not count against the `[storage]` quota.
--- - `$home`: the user's home folder. Only Official, Verified and local (unverified) plugins may declare it; a Community registry plugin may not (spec 9.2).
---
--- A path a method is given may start with `$data` or `$home`, never with
--- `$workspace` (give the thread's folder itself); any other path is
--- absolute. A relative path fails.
---
--- For a plugin whose tier may not use `$home` (Community), a thread folder
--- that is the user's home or holds it (`C:\Users`, a drive root, `/`) adds
--- nothing to `$workspace`, and an absolute path it declares that is or
--- holds the user's home covers nothing: either would reach ~/.ssh, the
--- shell profiles and the Startup folder, which the lists below do not
--- cover.
---
--- Paths are compared after resolving . and .. and symlinks: the check runs
--- on the real path of the deepest parent that exists, with the rest of the
--- path added to it. Names are compared ignoring case on Windows and macOS,
--- so .Claude/ and .GIT are the same as .claude/ and .git. On Windows a
--- name ending in a dot or a space, or a ':' anywhere after the drive (an
--- alternate stream), fails with h7/fs_denied; an 8.3 short name (PROGRA~1)
--- is resolved to its long name before the check.
---
--- On Windows a network share (`\\server\share\...`), a device path (`\\?\`,
--- `\\.\`) or a drive-relative path (`C:x`) fails with h7/fs_denied, decided
--- from the text before any file call: resolving such a path would connect
--- to that computer with the user's credentials. The one exception is a
--- path under a `$workspace` folder that is itself such a path.
---
--- Read, Exists and List never look, whatever `read` lists, at files that
--- hold other plugins' data, chats or sign-ins (Exists gives false, Read and
--- List nil; Write is refused there too):
---
--- - H7's home (`<home>`: secrets.toml, run/, other plugins' plugin-data), except the plugin's own `$data`.
--- - Each backend's chat history and sign-in files: claude's ~/.claude/ (projects/, .credentials.json) and ~/.claude.json, or all of CLAUDE_CONFIG_DIR when it is set; codex's ~/.codex/ (sessions/, auth.json), or all of CODEX_HOME when it is set.
---
--- Chats are read through History (powerful), not through Fs.
---
--- Write never writes, whatever `write` lists, to a path that would get a
--- plugin past the approval gate (spec 9.4) or run code later:
---
--- - H7's home (`<home>`, config.toml with its `[approvals]` allow list), except the plugin's own `$data`.
--- - A .claude/ folder, in any folder or in the user's home (claude reads its allow rules there before H7's gate sees a call).
--- - The user's ~/.claude.json (its mcpServers start programs) and, when CLAUDE_CONFIG_DIR or CODEX_HOME is set, anything under that folder.
--- - A folder's .h7/.
--- - A folder's .mcp.json (claude loads its servers, which start programs, on its next launch in a trusted folder).
--- - Any path with a .git part, file or folder, at any depth (a linked worktree's .git file, a submodule's .git, `.git/modules/<n>/config`): a redirected gitdir's config runs code on the next git status.
--- - The global git config: ~/.gitconfig, and the git/ folder in XDG_CONFIG_HOME (by default ~/.config).
---
--- Those writes fail with h7/fs_denied.
declare extern type Fs with
	--- A UTF-8 file of at most 1 MiB, or nil: no such file, a folder, a
	--- bigger or non-UTF-8 file, a path outside `read`, or one of the paths
	--- above that are never read.
	--- @scope read
	--- @since 2.0
	function Read(self, path: string): string?
	--- Whether a file or folder is there. False outside `read` and on the
	--- paths above that are never read.
	--- @scope read
	--- @since 2.0
	function Exists(self, path: string): boolean
	--- A folder's entries, sorted by name, or nil: no such folder, a path
	--- outside `read`, or one of the paths above that are never read. A
	--- link is listed as what it is, not followed: Dir is false and Size is
	--- the link's own. Size is 0 for a folder.
	--- @scope read
	--- @since 2.0
	function List(self, dir: string): { DirEntry }?
	--- Writes the whole file, making its folders. Atomic: the old file
	--- stays if the disk is full (h7/disk_full) or the write fails
	--- (h7/fs_failed). Fails with h7/fs_denied outside `write`, and on the
	--- paths above that are never written.
	--- @scope write
	--- @since 2.0
	function Write(self, path: string, text: string): (boolean, H7Error?)
	--- `path` joined onto `dir`; an absolute `path` replaces `dir`. A pure
	--- path helper: no file is touched and no permission is checked.
	--- @since 2.0
	function Join(self, dir: string, path: string): string
	--- The folder that holds `path`, or nil for a root or a bare name. A
	--- pure path helper: no file is touched and no permission is checked.
	--- @since 2.0
	function Parent(self, path: string): string?
end
