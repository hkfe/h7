local Threads = h7:GetService("Threads")

-- Each event as one line: seq, kind, turn, backend and what its body says.
local Seen: { string } = {}
local Errors: { string } = {}
local conn = nil

local function said(ev): string
	local body = ev.Body
	if ev.Kind == "thread.text" then
		return body.Text
	elseif ev.Kind == "thread.backend_swapped" then
		return body.From .. ">" .. body.Backend
	end
	return ""
end

local function record(ev)
	table.insert(
		Seen,
		string.format("%d %s %s %s %s", ev.Seq, ev.Kind, tostring(ev.Turn), tostring(ev.Backend), said(ev))
	)
end

local function connect(kinds: { string }?, thread: string?)
	if conn then
		conn:Disconnect()
	end
	conn = Threads.Events:Connect({ Kinds = kinds, Thread = thread }, record, function(code, last)
		table.insert(Errors, code .. " " .. tostring(last))
	end)
end

connect({ "text", "turn_started", "turn_ended", "backend_swapped" })

h7:GetService("Plugins"):Export({
	Seen = function()
		return table.concat(Seen, "\n")
	end,
	Only = function(kinds, thread)
		table.clear(Seen)
		connect(kinds, thread)
		return true
	end,
	Errors = function()
		return table.concat(Errors, "\n")
	end,
})
