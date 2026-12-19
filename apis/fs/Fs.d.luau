--!strict
-- Fs: files under the paths plugin.toml lists. H7's secrets.toml is never
-- readable. Paths are compared after resolving . and .. and symlinks.

--- @since 2.0
export type DirEntry = { Name: string, Dir: boolean, Size: number }

declare extern type Fs with
	--- A UTF-8 file of at most 1 MiB, or nil.
	--- @since 2.0
	function Read(self, path: string): string?
	--- @since 2.0
	function Exists(self, path: string): boolean
	--- @since 2.0
	function List(self, dir: string): { DirEntry }?
	--- Scope write. Atomic: the old file stays if the disk is full.
	--- @since 2.0
	function Write(self, path: string, text: string): (boolean, H7Error?)
	--- Pure path helpers; no permission is checked.
	--- @since 2.0
	function Join(self, dir: string, path: string): string
	--- @since 2.0
	function Parent(self, path: string): string?
end
