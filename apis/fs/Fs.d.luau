--!strict
-- Fs: files under the paths plugin.toml lists. H7's secrets.toml is never
-- readable. Paths are compared after resolving . and .. and symlinks.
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
