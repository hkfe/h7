--!strict
-- Beta: scopes and a second file.

declare extern type Beta with
	--- @since 2.0
	--- @scope read
	function Get(self, id: string): Item?
	--- @since 2.1
	--- @scope write
	--- @scope alpha.read if id is "x"
	function Put(self, id: string, item: Item): ()
	--- @since 2.0
	--- @deprecated use Get
	function Old(self): ()
end
