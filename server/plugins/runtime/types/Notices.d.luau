--!strict
-- Notices, as a plugin sees it (h7:GetService("Notices"), with notices
-- under [services] in plugin.toml): the generated Notices (server/services/
-- schema/notices.toml), whose Raise also takes an H7Error. Its severity
-- (fatal reads as error), code, message and next step become the
-- notice's. For plugins this declaration replaces the generated one
-- (h7-services-gen's luau/Notices.d.luau); tests/types.rs keeps the two
-- in step.

declare extern type Notices with
	--- Clears a notice.
	--- @tool notices:clear
	--- @since 1.0
	function Clear(self, id: string): Future<boolean>
	--- Open notices, newest first, at most limit (unset or 0 means 100).
	--- @tool notices:read
	--- @since 1.0
	function List(self, limit: number?): Future<{ NoticesNotice }>
	--- Raises a notice: level, code, message and next, or an H7Error
	--- (since 3.0). code is area/snake_case: a plugin raises codes in its
	--- own area.
	--- @tool notices:raise
	--- @error h7/notices_bad_notice
	--- @since 1.0
	Raise: ((self: Notices, level: string, code: string, message: string, next: string, problem: ProblemsProblem?) -> Future<string>)
		& ((self: Notices, err: H7Error) -> Future<string>)
end
