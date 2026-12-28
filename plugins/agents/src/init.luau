--!strict
-- Every thread on the server, Claude's todo lists, and its subagents.
--
-- ctrl+b: the threads list (src/threads.luau). Enter goes to a thread, or
-- into a subagent's transcript, where Esc comes back here; on "✓ N done" it
-- unfolds the finished subagents. It opens on the first thread that needs
-- you, so ctrl+b, Enter is the jump.
--
-- ctrl+t: the plan (src/plan.luau). Enter opens an agent; Esc there comes
-- back.
--
-- In the chat, each Task/Agent row is a live card while its subagent runs
-- or waits, and one line once it ends (src/card.luau). Enter on it in
-- transcript mode, or a click, opens the subagent's transcript.
--
-- Both lists are Tables bound to the live values: they follow every thread
-- with no timers and no event handlers.

local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Sessions = h7:GetService("Sessions")
local Agents = h7:GetService("Agents")
local Plugins = h7:GetService("Plugins")
local Card = require("./card")
local Plan = require("./plan")
local Threads = require("./threads")

-- The groups plugin, if installed: its live Groups give the headings.
local groups = Plugins:Get("groups")

local COLUMNS: { Column } = {
	{ Key = "name", Min = 12, Max = 30, Flex = true },
	{ Key = "where", Min = 14, Max = 14, Drop = 1 },
	{ Key = "now", Min = 12, Flex = true },
	{ Key = "time", Align = "right", Min = 3 },
}

local PLAN_COLUMNS: { Column } = {
	{ Key = "name", Min = 12, Flex = true },
	{ Key = "state", Min = 5, Max = 6, Align = "right", Drop = 1 },
	{ Key = "time", Align = "right", Min = 3 },
}

type List = { Rows: { TableRow }, Start: string? }

local threads: Openable

-- Enter on a row of the threads list.
local function activate(win: Window, id: string, unfolded: Value<{ [string]: boolean }>)
	local kind, sid, rest = string.match(id, "^(%a):([^:]+):?(.*)$")
	if kind == nil or sid == nil or kind == "g" then
		return
	end
	local session = Sessions:Get(sid)
	if not session then
		UI:Toast(win, "that thread is gone")
		return
	end
	if kind == "f" then
		local open = table.clone(unfolded:Get())
		open[sid] = if open[sid] then nil else true
		unfolded:Set(open)
	elseif kind == "t" then
		threads:Close(win)
		local here = win.Session:Get()
		if not (here and here.Id == sid) then
			win:OpenSession(session)
		end
	elseif kind == "a" and rest then
		if not Agents:Get(session, rest) then
			UI:Toast(win, "that agent is gone")
			return
		end
		threads:Close(win)
		win:OpenAgent(session, rest, { Back = "agents.threads" })
	end
end

threads = UI:Float({
	Id = "threads",
	Anchor = "center",
	Title = "threads",
	Footer = "↑↓ move · enter open · esc back",
	Keys = {
		q = {
			Desc = "close",
			Run = function(win: Window)
				threads:Close(win)
			end,
		},
	},
	Render = function(scope: Scope, win: Window, _props: any): Rendered
		local unfolded = scope:Value({} :: { [string]: boolean })
		local list = scope:Computed(function(use: Use): List
			local found = if groups then use(groups.Groups :: ReadValue<{ [string]: Threads.Group }>) else nil
			local rows, start = Threads.rows(use, use(Sessions.All), use(win.Session), use(unfolded), found)
			return { Rows = rows, Start = start }
		end)
		-- Where it opens; the client moves it from there.
		local selected = scope:Value(list:Get().Start)
		return UI.Table({
			Columns = COLUMNS,
			Rows = scope:Computed(function(use: Use): { TableRow }
				return use(list).Rows
			end),
			Selected = selected,
			Empty = "no threads yet: ctrl+r opens a chat",
			OnActivate = function(id: string)
				activate(win, id, unfolded)
			end,
		})
	end,
})

local plan: Openable
plan = UI:Float({
	Id = "plan",
	Anchor = "center",
	Width = 60,
	Title = "plan",
	Footer = "↑↓ move · enter open · esc close",
	Keys = {
		q = {
			Desc = "close",
			Run = function(win: Window)
				plan:Close(win)
			end,
		},
	},
	Render = function(scope: Scope, win: Window, _props: any): Rendered
		local list = scope:Computed(function(use: Use): { Rows: { TableRow }, Count: string }
			local session = use(win.Session)
			if not session then
				return { Rows = {}, Count = "" }
			end
			local rows, count = Plan.rows(use, session)
			return { Rows = rows, Count = count }
		end)
		local selected = scope:Value(nil :: string?)
		return UI.Column({
			Children = {
				UI.Text({
					Text = scope:Computed(function(use: Use): string
						local count = use(list).Count
						return if count == "" or count == "0/0" then "" else count .. " done"
					end),
					Color = "t3",
				}),
				UI.Table({
					Columns = PLAN_COLUMNS,
					Rows = scope:Computed(function(use: Use): { TableRow }
						return use(list).Rows
					end),
					Selected = selected,
					Empty = "no plan yet",
					OnActivate = function(id: string)
						local agentId = string.match(id, "^a:(.+)$")
						local session = win.Session:Get()
						if not agentId or not session then
							return
						end
						if not Agents:Get(session, agentId) then
							UI:Toast(win, "that agent is gone")
							return
						end
						plan:Close(win)
						win:OpenAgent(session, agentId, { Back = "agents.plan" })
					end,
				}),
			},
		})
	end,
})

Input:Map({
	Action = "threads",
	Keys = "ctrl+b",
	Desc = "Every thread, and the subagents at work",
	Run = function(inv: Invocation)
		threads:Toggle(inv.Window)
	end,
})

Input:Map({
	Action = "plan",
	Keys = "ctrl+t",
	Desc = "This thread's todos, with the subagent each took",
	Run = function(inv: Invocation)
		if not inv.Session then
			UI:Toast(inv.Window, "open a chat first", "warn")
			return
		end
		plan:Toggle(inv.Window)
	end,
})

-- The subagent cards in the chat.
UI:Decorate({
	Id = "subagent-card",
	Rows = "tool",
	ToolKinds = { "agent" },
	Place = "replace",
	Render = function(scope: Scope, row: ChatRow, _win: Window): Rendered
		local id = row.AgentId
		if not id then
			return nil
		end
		-- The row can show before H7 has registered the subagent: Watch is
		-- nil until then, and the base row shows meanwhile.
		local agent = Agents:Watch(row.Session, id)
		return scope:Computed(function(use: Use, inner: Scope): Node?
			local found = use(agent)
			if not found then
				return nil
			end
			return use(Card.render(inner, found))
		end)
	end,
	OnActivate = function(row: ChatRow, win: Window)
		if row.AgentId then
			win:OpenAgent(row.Session, row.AgentId)
		end
	end,
})
