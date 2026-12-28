--!strict
-- Presence: rich presence on a chat app's profile. One activity per plugin
-- per provider; H7 sends at most one update every 4 s (the latest).

--- @since 2.0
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

--- @since 2.0
export type PresenceStatus = {
	State: "connecting" | "connected" | "unavailable" | "off",
	Detail: string,
}

--- @since 2.0
export type PresenceConnection = Handle & {
	Set: (self: PresenceConnection, activity: Activity) -> (),
	Clear: (self: PresenceConnection) -> (),
	Status: ReadValue<PresenceStatus>,
}

declare extern type Presence with
	--- Connect to a provider plugin.toml lists. AppId: the provider's app id
	--- (empty: H7's own). Retries quietly while the app is not running.
	--- @scope providers
	--- @since 2.0
	function Connect(self, opts: { Provider: "discord", AppId: string? }): PresenceConnection
end
