# Net

Connects to {hosts}

HTTP to the hosts plugin.toml lists, and only those (redirects
included). Bare and wildcard hosts never reach a private address. A
redirect to another origin drops the Authorization, Cookie and Secret
headers; a redirect within the same origin keeps them.

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Parameters

| Parameter | Lists | Required | Values | Notes |
|---|---|---|---|---|
| `hosts` | hosts | yes |  |  |

## Net

### `Net:Request`

```luau
function Request(self, req: Request): Future<Response>
```

Errors: h7/net_host_denied, h7/net_timeout, h7/net_too_large, h7/net_failed, h7/unavailable, and h7/perm_denied for a Secret sent to a host outside its setting's hosts (before any connection).

Since 2.0. Needs `hosts`.

### `Net:Get`

```luau
function Get(self, url: string, headers: {read [string]: string | Secret}?): Future<Response>
```

Since 2.0. Needs `hosts`.

### `Net:Post`

```luau
function Post(self, url: string, body: string | JsonObject | JsonArray, headers: {read [string]: string | Secret}?): Future<Response>
```

Since 2.0. Needs `hosts`.

## Types

### `Request`

```luau
export type Request = {
	Url: string,
	--- Default GET. A HEAD response has an empty Body.
	Method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?,
	--- A Secret is accepted as a header value, for the hosts its setting allows.
	--- Read-only, so a typed { [string]: string } map is accepted too.
	Headers: { read [string]: string | Secret }?,
	--- A string is sent as is; a table (an object or an array) as JSON.
	Body: (string | JsonObject | JsonArray)?,
	--- For the whole request, redirects included. Default 30000; at most
	--- 60000 (a larger value is cut to it).
	TimeoutMs: number?,
	--- The largest body to accept, after decoding. Default 8 MiB; at most
	--- 32 MiB. A larger body fails the request with h7/net_too_large.
	MaxBytes: number?,
}
```

Since 2.0.

### `Response`

```luau
export type Response = {
	Status: number,
	--- Names are lowercase: read Headers["content-type"], not "Content-Type".
	Headers: { [string]: string },
	Body: string,
	--- The URL that answered, after redirects.
	Url: string,
	--- The body parsed as JSON, or nil and h7/json.
	Json: (self: Response) -> (any, H7Error?),
}
```

Since 2.0.
