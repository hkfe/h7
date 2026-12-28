--!strict
-- Name a store's value type at the call: GetStore<<T>> and GetRecord<<T>>.
-- `local titles: Record<TitleState> = Storage:GetRecord("titles")` does not
-- type-check: Luau infers Record<unknown> before it sees the annotation.
-- titles is the thread record the Storage header declares: one value per
-- thread, with every field its schema requires.
local Storage = h7:GetService("Storage")

type TitleState = { title: string, at_turn: number, at_ms: number, off: boolean? }

local titles = Storage:GetRecord<<TitleState>>("titles")

local function _retitle(session: Session, title: string, turn: number, now: number)
	local current: TitleState? = titles:Get(session)
	if current and current.off then
		return
	end
	local _ok, _err = titles:Set(session, { title = title, at_turn = turn, at_ms = now })
end

local seen = Storage:GetStore<<number>>("seen")
local _count: number = seen:Get("runs") or 0
seen:Update("runs", function(old: number?): number?
	return (old or 0) + 1
end)
local _live: ReadValue<number?> = seen:Watch("runs")
