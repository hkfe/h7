local UI = h7:GetService("UI")
local Backends = h7:GetService("Backends")

local heard = h7.Root:Value("none")

-- Observe only: the hook's name, the tool it is about, and whether the
-- thread came with it.
Backends.Hook:Connect(function(session, hook)
	local tool = if type(hook.Payload) == "table" then hook.Payload.tool_name else nil
	local thread = if session ~= nil and session.Id ~= nil then "thread" else "no thread"
	heard:Set(hook.Name .. " " .. tostring(tool) .. " " .. thread)
end)

UI:Segment({
	Id = "hooks",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				local codex = "absent"
				for _, b in use(Backends.All) do
					if b.Id == "codex" then
						codex = if b.Enabled then "on" else "off"
					end
				end
				return "hooker: " .. use(heard) .. " | codex " .. codex
			end),
		})
	end,
})
