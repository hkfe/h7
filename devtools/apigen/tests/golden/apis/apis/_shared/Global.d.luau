--!strict
-- The global. GENERATED PART: the GetService overloads below are written by
-- devtools/apigen from apis.toml; the rest of this file is hand-written.

declare extern type H7 with
	--- The service named.
	--- @since 2.0
	function GetService(self, name: "Alpha"): Alpha
	function GetService(self, name: "Beta"): Beta

	--- @since 2.0
	function About(self): string
end

declare h7: H7
