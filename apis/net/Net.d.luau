--!strict
-- Net: HTTP to the hosts plugin.toml lists, and only those (redirects
-- included). Bare and wildcard hosts never reach a private address.

--- @since 2.0
export type Request = {
	Url: string,
	Method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE")?,
	--- A Secret is accepted as a header value, for the hosts its setting allows.
	--- Read-only, so a typed { [string]: string } map is accepted too.
	Headers: { read [string]: string | Secret }?,
	--- A string is sent as is; a table (an object or an array) as JSON.
	Body: (string | JsonObject | JsonArray)?,
	TimeoutMs: number?,
}

--- @since 2.0
export type Response = {
	Status: number,
	Headers: { [string]: string },
	Body: string,
	--- The body parsed as JSON, or nil and h7/json.
	Json: (self: Response) -> (any, H7Error?),
}

declare extern type Net with
	--- Errors: h7/net_host_denied, h7/net_timeout, h7/net_failed, h7/unavailable.
	--- @scope hosts
	--- @since 2.0
	function Request(self, req: Request): Future<Response>
	--- @scope hosts
	--- @since 2.0
	function Get(self, url: string, headers: { read [string]: string | Secret }?): Future<Response>
	--- @scope hosts
	--- @since 2.0
	function Post(self, url: string, body: string | JsonObject | JsonArray, headers: { read [string]: string | Secret }?): Future<Response>
end
