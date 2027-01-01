--!strict
-- What groups shares with other plugins.

--- A named set of chats.
export type Group = {
	Name: string,
	--- Chat ids, newest first.
	Chats: { string },
	Color: "accent" | "muted",
}

--- Anything with a chat id; a Session passes.
type SessionLike = { ChatId: string }

export type Exports = {
	--- The group a chat is in, if any.
	GroupOf: (session: SessionLike) -> Future<Group?>,
	--- Every group by name, live.
	Groups: ReadValue<{ [string]: Group }>,
	--- A label for a group: "Group" in this text is not a type.
	Label: (Group: string) -> string,
}
