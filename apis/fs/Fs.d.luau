--!strict
-- Fs: files under the paths plugin.toml lists. H7's secrets.toml is never
-- readable. Paths are compared after resolving . and .. and symlinks: the
-- check runs on the real path of the deepest parent that exists, with the
-- rest of the path added to it. Names are compared ignoring case on Windows
-- and macOS, so .Claude/ and .GIT are the same as .claude/ and .git. On
-- Windows a name ending in a dot or a space, or a ':' anywhere after the
-- drive (an alternate stream), fails with h7/fs_denied; an 8.3 short name
-- (PROGRA~1) is resolved to its long name before the check.
--
-- $workspace is every folder a thread runs in, and below. A thread folder
-- that is the user's home or holds it (C:\Users, a drive root, /) adds
-- nothing to $workspace for a plugin whose tier may not use $home (spec
-- 9.2; Community): that would reach ~/.ssh, the shell profiles and the
-- Startup folder, which the list below does not cover. Git and Workspace
-- use this same $workspace.
--
-- Write never writes, whatever write lists, to a path that would get a
-- plugin past the approval gate (spec 9.4) or run code later:
--   - H7's home (<home>, config.toml with its [approvals] allow list),
--     except the plugin's own $data;
--   - a .claude/ folder, in any folder or in the user's home (claude reads
--     its allow rules there before H7's gate sees a call);
--   - the user's ~/.claude.json (its mcpServers start programs) and, when
--     CLAUDE_CONFIG_DIR is set, anything under that folder;
--   - a folder's .h7/;
--   - a folder's .mcp.json (claude loads its servers, which start programs,
--     on its next launch in a trusted folder);
--   - any path with a .git part, file or folder, at any depth (a linked
--     worktree's .git file, a submodule's .git, .git/modules/<n>/config):
--     a redirected gitdir's config runs code on the next git status;
--   - the global git config: ~/.gitconfig, and git/config under
--     XDG_CONFIG_HOME (default ~/.config).
-- Those writes fail with h7/fs_denied.

--- @since 2.0
export type DirEntry = { Name: string, Dir: boolean, Size: number }

declare extern type Fs with
	--- A UTF-8 file of at most 1 MiB, or nil.
	--- @scope read
	--- @since 2.0
	function Read(self, path: string): string?
	--- @scope read
	--- @since 2.0
	function Exists(self, path: string): boolean
	--- @scope read
	--- @since 2.0
	function List(self, dir: string): { DirEntry }?
	--- Atomic: the old file stays if the disk is full. Fails with
	--- h7/fs_denied outside write, and on the paths the header lists.
	--- @scope write
	--- @since 2.0
	function Write(self, path: string, text: string): (boolean, H7Error?)
	--- Pure path helpers; no permission is checked.
	--- @since 2.0
	function Join(self, dir: string, path: string): string
	--- @since 2.0
	function Parent(self, path: string): string?
end
