--!strict
-- Shared types.

--- A subscription.
--- @since 2.0
declare extern type Connection with
	--- False once disconnected.
	--- @since 2.0
	Connected: boolean
	--- @since 2.0
	function Disconnect(self): ()
end

--- A one-off event.
--- @since 2.0
export type Signal<T...> = {
	--- Call fn every time.
	read Connect: (self: any, fn: (T...) -> ()) -> Connection,
	read Wait: (self: any) -> T...,
}

--- @since 2.0
export type Mode =
	| "a"
	| "b"

declare h7: {
	--- The JSON null.
	null: any,
}
