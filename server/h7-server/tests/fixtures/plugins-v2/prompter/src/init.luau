local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Prompt = h7:GetService("Prompt")

-- What the last chip's handle heard, and how many chips its thread has
-- (Prompt:Chips is live).
local heard = h7.Root:Value("none")
local watched = h7.Root:Value(nil)

UI:Segment({
	Id = "chips",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				local list = use(watched)
				local count = if list then tostring(#use(list)) else "-"
				return "prompter " .. use(heard) .. " | chips " .. count
			end),
		})
	end,
})

Input:Command({
	Name = "chip",
	Description = "Attach a chip; \"sticky\" keeps it",
	Run = function(inv)
		local session = inv.Session
		if session == nil then
			heard:Set("no session")
			return
		end
		local chip, err = Prompt:Attach(session, {
			Title = "PR #212 · 2 failing checks",
			Body = "error: tail",
			Kind = "log",
			Sticky = inv.Args == "sticky",
		})
		if chip == nil then
			heard:Set(if err then err.code else "no chip")
			return
		end
		heard:Set("attached")
		chip.Sent:Connect(function()
			heard:Set("sent")
		end)
		chip.Dismissed:Connect(function()
			heard:Set("dismissed")
		end)
		watched:Set(Prompt:Chips(session))
	end,
})
