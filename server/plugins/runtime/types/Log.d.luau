--!strict
-- Log: the plugin's own log (h7:GetService("Log"), no [services] entry),
-- which /plugin log shows. print writes an info line and warn a warn line
-- to the same log. Hand-written: local/log.toml declares the service and
-- its scope, and a local service has no calls in the schema.
-- Every line is redacted before it is stored: home paths, user names,
-- tokens and every value in the person's secrets.toml become placeholders
-- ([secret] for a vault value). A line keeps at most 2 KB. A plugin writes
-- at most 200 lines a minute; past that lines are dropped, and the next
-- minute starts with one "dropped N lines" warn line. A plugin that goes
-- quiet after a burst writes that line only when it writes again.
-- message is text or an error value: an error writes as "<code>: <message>",
-- then its fix when it has one.
-- fields go after the message as JSON; a field that holds a secret in any
-- H7 message (such as value) shows as [secret].
-- Errors: h7/bad_argument when message is not a string or an error value
-- (a code and a message), or fields is not JSON data.

declare extern type Log with
	--- @since 2.0
	function Info(self, message: string | H7Error, fields: JsonObject?): ()
	--- @since 2.0
	function Warn(self, message: string | H7Error, fields: JsonObject?): ()
	--- An error line. It is not a plugin error: it never stops the plugin.
	--- @since 2.0
	function Error(self, message: string | H7Error, fields: JsonObject?): ()
end
