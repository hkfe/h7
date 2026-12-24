--!strict
-- Log: the plugin's log (in /plugins, `l`) and its declared problems.
-- Log lines never show in the chat; problems do, rate-limited.
-- A line's fields must be JSON: log a caught error as tostring(err).

declare extern type Log with
	--- @since 2.0
	function Info(self, message: string, fields: JsonObject?): ()
	--- @since 2.0
	function Warn(self, message: string, fields: JsonObject?): ()
	--- @since 2.0
	function Error(self, message: string, fields: JsonObject?): ()
	--- Show problem "<plugin>/<code>" from plugin.toml [errors] (a small notice;
	--- `l` opens the log) and record it for /plugins. Returns the error value.
	--- @since 2.0
	function Problem(self, code: string, vars: { [string]: any }?): H7Error
	--- Problem, then raise it. Like every H7 error, what it raises reads
	--- "<plugin>/<code>: <message>" (tostring(err) after a pcall); it is
	--- not the H7Error table Problem returns, so err.code is nil.
	--- @since 2.0
	function Fail(self, code: string, vars: { [string]: any }?): never
end
