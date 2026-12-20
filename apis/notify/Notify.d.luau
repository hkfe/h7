--!strict
-- Notify: OS notifications. Each plugin may send at most 6 notes a minute
-- (60 s); one more fails with h7/too_many. H7 drops control characters but
-- newline and tab, and cuts a title longer than 120 characters or a body
-- longer than 400 to that length, the last one an ellipsis. Quiet hours and
-- when to notify are the plugin's policy.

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
