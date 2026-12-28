--!strict
-- Net, as a plugin sees it (h7:GetService("Net"), with net under
-- [services] in plugin.toml): the generated Net (server/services/schema/
-- net.toml), whose Request takes a Secret as a header value. The hosts a
-- plugin reaches are its [services] net hosts: a bare host or an origin's
-- host by name, and a wildcard *.example.com the names under it (never a
-- private address). A request follows up to 5 redirects, as on 0.5: each
-- hop must be one of those hosts and passes the private-address rule, and
-- a hop to another origin drops the Authorization, Cookie and Secret
-- headers. For plugins this declaration replaces the generated
-- one (h7-services-gen's luau/Net.d.luau); tests/types.rs keeps the two
-- in step.

--- One request header. Value is a string, or a Secret from Secrets:Get
--- (sent only to the hosts its setting lists).
--- @since 2.0
export type NetHeaderIn = {
	Name: string,
	Value: string | Secret,
}

--- 0.5's request (plugin API v2 as 0.5 had it), for Net:Request{...}.
--- @since 2.0
export type NetRequestTable = {
	Url: string,
	--- Default GET.
	Method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?,
	--- A Secret is accepted as a header value, for the hosts its setting allows.
	Headers: { read [string]: string | Secret }?,
	--- A string is sent as is; a table (an object or an array) as JSON, with
	--- Content-Type: application/json unless Headers sets one.
	Body: (string | JsonObject | JsonArray)?,
	--- Default 30000; at most 60000 (a larger value is cut to it).
	TimeoutMs: number?,
	--- The largest body to accept. Default 8 MiB, at most 32 MiB (a larger
	--- value is cut to it); a larger body fails with h7/net_too_large.
	MaxBytes: number?,
}

--- 0.5's response.
--- @since 2.0
export type NetResponse = {
	Status: number,
	--- Names are lowercase; a repeated header's values are joined with ", ".
	Headers: { [string]: string },
	Body: string,
	--- The URL that answered, after redirects.
	Url: string,
	--- The body parsed as JSON, or nil and h7/json.
	Json: (self: NetResponse) -> (any, H7Error?),
}

declare extern type Net with
	--- 0.5's form: one request table, a Future of 0.5's response. Errors
	--- (0.5's codes): h7/net_host_denied, h7/net_timeout, h7/net_too_large,
	--- h7/net_failed, h7/bad_argument; h7/perm_denied for a Secret to a host
	--- its setting does not list (thrown, before anything is sent).
	--- @tool net:request
	--- @since 2.0
	function Request(self, req: NetRequestTable): Future<NetResponse>
	--- Sends one HTTP request, following up to 5 redirects (each hop
	--- checked like the first; another origin drops Authorization, Cookie
	--- and Secret headers); the body is cut at max_bytes (default 8 MiB,
	--- at most 32 MiB). A Secret header value goes out by name: the net
	--- service puts in the value, for this plugin only, and marks the
	--- header sensitive.
	--- Errors: h7/net_host_not_allowed, h7/net_private_address,
	--- h7/net_bad_url, h7/net_failed; h7/denied for a Secret to a host its
	--- setting does not list, and h7/bad_argument for a Secret that is not
	--- set or a 7th argument (before anything is sent).
	--- @tool net:request
	--- @since 1.1
	function Request(self, method: string, url: string, headers: { NetHeaderIn }, body: buffer?, timeout_ms: number?, max_bytes: number?): Future<NetRequestReply>
	--- Net:Request{ Url = url, Headers = headers }.
	--- @tool net:request
	--- @since 2.0
	function Get(self, url: string, headers: { read [string]: string | Secret }?): Future<NetResponse>
	--- Net:Request{ Url = url, Method = "POST", Body = body, Headers = headers }.
	--- @tool net:request
	--- @since 2.0
	function Post(self, url: string, body: string | JsonObject | JsonArray, headers: { read [string]: string | Secret }?): Future<NetResponse>
end
