--!strict
-- models: /model and /mode. Without an argument each opens a list: what
-- each one is, the current one marked; arrows or a number choose, enter
-- applies. After the model, /model asks how hard it should think (the
-- effort), where the backend has efforts. The first row of each list,
-- `default`, leaves it to the agent; an agent that lists no models
-- still takes a name typed after /model. `/model haiku`,
-- `/model opus high` and `/mode plan` set them at once.
--
-- The lists come from the thread's backend (Backends:Of), so a Codex
-- thread shows Codex's models. The CLI takes the effort only when it
-- starts, so a new one applies from the next message.

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Backends = h7:GetService("Backends")
local Choices = require("./choices")

type Pick = {
	choices: { Choice },
	selected: Value<string?>,
	apply: (win: Window, choice: Choice) -> (),
}

-- The list open in each window.
local picks: { [number]: Pick } = {}
local picker: Openable

local function choose(win: Window, index: number?)
	local pick = picks[win.Id]
	if not pick then
		return
	end
	local chosen: Choice? = nil
	if index then
		chosen = pick.choices[index]
	else
		chosen = Choices.find(pick.choices, pick.selected:Get() or "")
	end
	if not chosen then
		return
	end
	picks[win.Id] = nil
	picker:Close(win)
	pick.apply(win, chosen)
end

local keys: SurfaceKeys = {
	enter = {
		Desc = "apply",
		Run = function(win: Window)
			choose(win, nil)
		end,
	},
}
for n = 1, 9 do
	keys[tostring(n)] = {
		Desc = "choose " .. n,
		Run = function(win: Window)
			choose(win, n)
		end,
	}
end

picker = UI:Float({
	Id = "pick",
	Anchor = "center",
	Width = 64,
	Footer = "↑↓ or 1-9 choose · enter apply · esc cancel",
	Keys = keys,
	Render = function(_scope: Scope, win: Window, props: any): Rendered
		local pick = picks[win.Id]
		if not pick then
			return nil
		end
		local items: { ListItem } = {}
		for i, choice in pick.choices do
			local current = choice.Id == props.current
			local parts = {
				UI.Text({ Text = i .. ".", Color = "t3" }),
				UI.Text({ Text = choice.Label, Color = if current then "accent" else "t1", Bold = current }),
			}
			if choice.Description ~= "" then
				table.insert(parts, UI.Text({ Text = choice.Description, Color = "t3" }))
			end
			if current then
				table.insert(parts, UI.Text({ Text = "(current)", Color = "accent" }))
			end
			local item: ListItem = { Id = choice.Id, Content = UI.Row({ Gap = 1, Children = parts }) }
			table.insert(items, item)
		end
		return UI.Column({
			Children = {
				UI.Text({ Text = props.title, Color = "t2" }),
				UI.List({ Items = items, Selected = pick.selected }),
			},
		})
	end,
})
-- Esc closed it. Signals come later than the call that fired them, so the
-- effort list may already be open after the model's closed: keep that one.
picker.Closed:Connect(function(win: Window)
	if not picker:IsOpen(win):Get() then
		picks[win.Id] = nil
	end
end)

local function open(win: Window, title: string, choices: { Choice }, current: string, apply: (Window, Choice) -> ())
	local at = Choices.find(choices, current)
	picks[win.Id] = {
		choices = choices,
		selected = h7.Root:Value(if at then at.Id else (if choices[1] then choices[1].Id else nil)),
		apply = apply,
	}
	picker:Open(win, { title = title, current = if at then at.Id else nil })
end

-- Whether the thread still runs on the agent `backend` that the open list
-- is of. If not, says so: the choice is none of the new agent's.
local function still(win: Window, session: Session, backend: string): boolean
	if session.Backend == backend then
		return true
	end
	UI:Toast(win, "nothing changed: the thread changed agent meanwhile", "warn")
	return false
end

local function setEffort(win: Window, session: Session, effort: string)
	if effort == (session.Effort:Get() or "default") then
		return
	end
	session:SetEffort(effort)
	UI:Toast(win, "effort " .. effort .. ": from your next message")
end

local function need(inv: Invocation): Session?
	if not inv.Session then
		UI:Toast(inv.Window, "open a chat first", "warn")
	end
	return inv.Session
end

-- The row of Models the thread's model is: only the very id. A full id
-- (`claude-opus-5-5`, `sonnet[1m]`) is none of them, so picking the alias
-- still switches to it.
local function modelOf(session: Session): string
	local model = session.Model:Get()
	return if model and model ~= "" then model else "default"
end

Input:Command({
	Name = "model",
	Description = "Switch the model: /model [model] [effort]",
	Args = "[model] [effort]",
	Run = function(inv: Invocation)
		local session = need(inv)
		if not session then
			return
		end
		local backend = session.Backend
		local info = Backends:Of(session)
		local efforts = Choices.efforts(info)
		if inv.Args ~= "" then
			-- Checked here: a thread whose CLI is not running keeps any text
			-- and passes it to the next start, which fails then.
			local model, effort = string.match(inv.Args, "^(%S+)%s+(%S+)$")
			if model and effort then
				local known = Choices.find(efforts, effort)
				if not known or not info.Caps.Effort then
					UI:Toast(inv.Window, "effort is one of " .. Choices.ids(efforts) .. ", not " .. effort, "warn")
					return
				end
				session:SetModel(model)
				setEffort(inv.Window, session, known.Id)
			elseif string.find(inv.Args, "%s") then
				UI:Toast(inv.Window, "usage: /model <model> [effort]", "warn")
			else
				session:SetModel(inv.Args)
			end
			return
		end
		local models = Choices.models(info)
		if #models == 0 then
			UI:Toast(inv.Window, info.Name .. " lists no models: /model <name> sets one", "warn")
			return
		end
		local current = modelOf(session)
		open(inv.Window, "model", models, current, function(win: Window, chosen: Choice)
			if not still(win, session, backend) then
				return
			end
			if chosen.Id ~= current then
				session:SetModel(chosen.Id)
			end
			-- A backend with no efforts is asked none.
			if not info.Caps.Effort or #efforts == 1 then
				return
			end
			-- Then how hard it thinks; enter keeps what is set, and the first
			-- row, `default`, leaves it to the CLI.
			local effort = session.Effort:Get() or "default"
			open(win, "effort", efforts, effort, function(w: Window, picked: Choice)
				if still(w, session, backend) then
					setEffort(w, session, picked.Id)
				end
			end)
		end)
	end,
})

Input:Command({
	Name = "mode",
	Description = "Switch the permission mode: /mode [mode]",
	Args = "[mode]",
	Run = function(inv: Invocation)
		local session = need(inv)
		if not session then
			return
		end
		local backend = session.Backend
		local modes = Backends:Of(session).Modes
		if inv.Args ~= "" then
			local mode = Choices.find(modes, inv.Args)
			if not mode then
				UI:Toast(inv.Window, "mode is one of " .. Choices.ids(modes), "warn")
				return
			end
			session:SetMode(mode.Id)
			return
		end
		local current = session.Mode:Get()
		open(inv.Window, "permission mode", modes, current, function(win: Window, chosen: Choice)
			if still(win, session, backend) and chosen.Id ~= current then
				session:SetMode(chosen.Id)
			end
		end)
	end,
})
