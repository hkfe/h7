--!strict
-- What groups shares with other plugins (the threads list reads Groups).

--- One group of threads: its label, and the chat ids in it in thread order.
export type Group = {
	Name: string,
	Chats: { string },
}

export type Exports = {
	--- Every group by its label, live. Empty when grouping is off.
	Groups: ReadValue<{ [string]: Group }>,
	--- The group a chat is in, by chat id; nil when grouping is off or the
	--- chat has no live thread.
	GroupOf: (chatId: string) -> Future<Group?>,
}
