--!strict
-- Notify: OS notifications. H7 rate-limits per plugin; quiet hours and when
-- to notify are the plugin's policy.

--- @since 2.0
export type Note = {
	Title: string,
	Body: string,
	--- A later note with the same tag replaces this one.
	Tag: string?,
	Urgency: ("low" | "normal" | "critical")?,
	--- The thread a click opens, where the OS supports actions.
	Session: Session?,
}

declare extern type Notify with
	--- true once handed to the OS; false and h7/too_many or h7/unavailable.
	--- @since 2.0
	function Send(self, note: Note): (boolean, H7Error?)
end
