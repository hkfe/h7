--!strict
-- Secrets: handles to this plugin's own secret settings
-- (h7:GetService("Secrets"), with secrets under [services] in plugin.toml).
-- A secret setting is declared in plugin.toml [settings.<key>] with
-- secret = true and the hosts it may go to; its value is the person's, in
-- <home>/secrets.toml under [plugins.<name>]. The plugin never sees the
-- value: it gets a Secret (apis/_shared/Core.d.luau), which only
-- Net:Request accepts, as a header value, for those hosts. For plugins
-- this declaration replaces the generated one (luau/Secrets.d.luau),
-- whose vault calls need a server actor's isolation.

declare extern type Secrets with
	--- The handle for one of this plugin's own secret settings, or nil while
	--- it is unset (and always for a dev folder's plugin). A renamed_from
	--- key is still found. tostring gives "<secret key>".
	--- Errors: h7/bad_argument when key is not a secret = true setting of
	--- this plugin.
	--- @since 2.0
	function Get(self, key: string): Secret?
end
