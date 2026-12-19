--!strict
-- Log: the plugin's log (in /plugins, `l`) and its declared problems.
-- Log lines never show in the chat; problems do, rate-limited.

declare extern type Log with
	--- @since 2.0
	function Info(self, message: string, fields: { [string]: Json }?): ()
	--- @since 2.0
	function Warn(self, message: string, fields: { [string]: Json }?): ()
	--- @since 2.0
	function Error(self, message: string, fields: { [string]: Json }?): ()
	--- Show problem "<plugin>/<code>" from plugin.toml [errors] (a small notice;
	--- `l` opens the log) and record it for /plugins. Returns the error value.
	--- @since 2.0
	function Problem(self, code: string, vars: { [string]: any }?): H7Error
	--- Problem, then raise it.
	--- @since 2.0
	function Fail(self, code: string, vars: { [string]: any }?): never
end
