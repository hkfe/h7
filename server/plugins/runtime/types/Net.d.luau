--!strict
-- Net, as a plugin sees it (h7:GetService("Net"), with net under
-- [services] in plugin.toml): the generated Net (server/services/schema/
-- net.toml), whose Request takes a Secret as a header value. The hosts a
-- plugin reaches are its [services] net hosts: a bare host or an origin's
-- host by name, and a wildcard *.example.com the names under it (never a
-- private address). For plugins this declaration replaces the generated
-- one (h7-services-gen's luau/Net.d.luau); tests/types.rs keeps the two
-- in step.

--- One request header. Value is a string, or a Secret from Secrets:Get
--- (sent only to the hosts its setting lists).
--- @since 2.0
export type NetHeaderIn = {
	Name: string,
	Value: string | Secret,
}

declare extern type Net with
	--- Sends one HTTP request; the body is cut at max_bytes (default and
	--- maximum 4 MiB). A Secret header value goes out by name: the net
	--- service puts in the value, for this plugin only, and marks the
	--- header sensitive.
	--- Errors: h7/net_host_not_allowed, h7/net_private_address,
	--- h7/net_bad_url, h7/net_failed; h7/denied for a Secret to a host its
	--- setting does not list, and h7/bad_argument for a Secret that is not
	--- set or a 7th argument (before anything is sent).
	--- @tool net:request
	--- @since 1.1
	function Request(self, method: string, url: string, headers: { NetHeaderIn }, body: buffer?, timeout_ms: number?, max_bytes: number?): Future<NetRequestReply>
end
