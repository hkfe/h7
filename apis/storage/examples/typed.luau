--!strict
-- Name a store's value type at the call: GetStore<<T>> and GetRecord<<T>>.
-- `local titles: Record<TitleState> = Storage:GetRecord("titles")` does not
-- type-check: Luau infers Record<unknown> before it sees the annotation.
local Storage = h7:GetService("Storage")

type TitleState = { title: string, at_turn: number, off: boolean? }

local titles = Storage:GetRecord<<TitleState>>("titles")
local current: TitleState? = titles:Get("")
if current then
	local _title: string = current.title
end
local _ok, _err = titles:Set("", { title = "Parsing argv", at_turn = 1 })

local seen = Storage:GetStore<<number>>("seen")
local _count: number = seen:Get("runs") or 0
seen:Update("runs", function(old: number?): number?
	return (old or 0) + 1
end)
local _live: ReadValue<number?> = seen:Watch("runs")
