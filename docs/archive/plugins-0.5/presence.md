# Presence

Shows what you do in H7 on your {providers} profile

Rich presence on a chat app's profile. One activity per plugin
per provider; H7 sends at most one update every 4 s (the latest).

| | |
|---|---|
| Version | 2.0.0 |
| Set | capability |
| Stability | stable |
| Sensitivity | sensitive: one line each |

## Parameters

| Parameter | Lists | Required | Values | Notes |
|---|---|---|---|---|
| `providers` | enum-list | yes | `discord` |  |

## Presence

### `Presence:Connect`

```luau
function Connect(self, opts: {Provider: "discord", AppId: string?}): PresenceConnection
```

Connect to a provider plugin.toml lists. AppId: the provider's app id (empty: H7's own). Retries quietly while the app is not running.

Since 2.0. Needs `providers`.

## Types

### `Activity`

```luau
export type Activity = {
	Details: string?,
	State: string?,
	--- Unix seconds the elapsed timer counts from.
	Start: number?,
	LargeImage: string?,
	LargeText: string?,
	SmallImage: string?,
	SmallText: string?,
}
```

Since 2.0.

### `PresenceStatus`

```luau
export type PresenceStatus = {
	State: "connecting" | "connected" | "unavailable" | "off",
	Detail: string,
}
```

Since 2.0.

### `PresenceConnection`

```luau
export type PresenceConnection = Handle & {
	Set: (self: PresenceConnection, activity: Activity) -> (),
	Clear: (self: PresenceConnection) -> (),
	Status: ReadValue<PresenceStatus>,
}
```

Since 2.0.
