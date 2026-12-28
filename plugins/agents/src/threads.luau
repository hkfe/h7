--!strict
-- The threads list's rows: every thread on the server, in the list's order.
--
--   ▶ ⠋ fix the parser   here       Bash cargo test        2m ago
--     ◆ release notes    docs       asks: Allow Bash?      9m ago
--       ⠋ audit hub.rs              Read src/hub.rs        1m ago
--       ✓ 3 done
--     · refactor         2 windows  Codex CLI · idle       1h ago
--     ○ old chat         api                               3d ago (dimmed)
--
-- This window's thread first (▶), then the ones that need you (waiting on
-- an answer with no window on them, the oldest wait first), then the rest
-- by last activity, then the dormant ones, dimmed. A thread on another
-- agent than Claude Code says which before what it is doing. A thread's
-- running and waiting subagents are under it; its finished ones fold into one
-- "✓ N done" row that Enter unfolds.
--
-- With the groups plugin, threads of one group stay together under a
-- heading, each group where its first thread would be, when there are two
-- groups or more.

local UI = h7:GetService("UI")
local Agents = h7:GetService("Agents")
local Backends = h7:GetService("Backends")

local M = {}

--- What groups shares (its src/exports.luau); only Groups is read here.
export type Group = { Name: string, Chats: { string } }

local function text(t: string, color: Token, bold: boolean?): Node
	return UI.Text({ Text = t, Color = color, Bold = bold })
end

local function spans(list: { Node }): Node
	return UI.Row({ Gap = 0, Children = list })
end

--- The last part of a path: "/home/me/h7" -> "h7".
function M.folder(cwd: string): string
	return string.match(cwd, "([^/\\]+)[/\\]*$") or cwd
end

-- "Bash cargo test": the verb, then the rest dimmer.
local function doing(action: string?, color: Token?): { Node }
	if not action or action == "" then
		return {}
	end
	local verb, rest = string.match(action, "^(%S+)%s*(.*)$")
	local out = { text(verb or action, color or "t2") }
	if rest and rest ~= "" then
		table.insert(out, text(" " .. rest, "t3"))
	end
	return out
end

local function asks(question: string?): Node
	if not question or question == "" then
		return text("waiting on you", "accent")
	end
	local out = { text("asks: ", "accent") }
	for _, node in doing(question, "t1") do
		table.insert(out, node)
	end
	return spans(out)
end

-- What one thread is, read once for this draw.
type Info = {
	Session: Session,
	State: SessionState,
	Title: string,
	SinceMs: number,
	Windows: number,
	Asks: string?,
	Action: string?,
	ChatId: string?,
}

local function info(use: Use, session: Session): Info
	return {
		Session = session,
		State = use(session.State),
		Title = use(session.Title),
		SinceMs = use(session.SinceMs),
		Windows = use(session.Windows),
		Asks = use(session.Asks),
		Action = use(session.Action),
		ChatId = use(session.ChatId),
	}
end

--- Waiting on an answer, with no window on it.
local function needsYou(t: Info, here: boolean): boolean
	return t.State == "waiting" and not here and t.Windows == 0
end

--- Every thread in the list's order, and whether the first is this window's.
local function ordered(all: { Info }, here: Session?): ({ Info }, boolean)
	local mine: { Info }, need: { Info }, active: { Info }, dormant: { Info } = {}, {}, {}, {}
	for _, t in all do
		-- By id: two handles to one thread need not be one table.
		if here ~= nil and t.Session.Id == here.Id then
			table.insert(mine, t)
		elseif needsYou(t, false) then
			table.insert(need, t)
		elseif t.State == "dormant" then
			table.insert(dormant, t)
		else
			table.insert(active, t)
		end
	end
	local function by(oldest: boolean)
		return function(a: Info, b: Info): boolean
			if a.SinceMs ~= b.SinceMs then
				return if oldest then a.SinceMs < b.SinceMs else a.SinceMs > b.SinceMs
			end
			return a.Session.Id < b.Session.Id
		end
	end
	table.sort(need, by(true))
	table.sort(active, by(false))
	table.sort(dormant, by(false))
	local out = {}
	for _, list in { mine, need, active, dormant } do
		for _, t in list do
			table.insert(out, t)
		end
	end
	return out, #mine > 0
end

local function glyph(t: Info): Node
	if t.State == "dormant" then
		return text("○", "t4")
	elseif t.State == "waiting" then
		return text("◆", "accent", true)
	elseif t.State == "busy" then
		return UI.Spinner({ Preset = "spinner", Color = "agent" })
	elseif t.State == "ended" and t.Session.Background then
		return text("×", "err")
	end
	return text("·", "t3")
end

local function now(t: Info): Node?
	if t.State == "dormant" then
		return nil
	elseif t.State == "waiting" then
		return asks(t.Asks)
	elseif t.State == "busy" then
		return if t.Action then spans(doing(t.Action)) else text("thinking", "t3")
	elseif t.State == "ended" and t.Session.Background then
		return text("its claude ended", "err")
	end
	return text("idle", "t3")
end

-- "Codex CLI · idle": the agent it runs on, unless that is Claude Code, then
-- what it is doing. First, so that a narrow window cuts the rest; a long
-- name (config.toml's) is cut itself, so that the rest shows.
local AGENT_MAX = 16
local function onAgent(session: Session, doingNow: Node?): Node?
	if session.Backend == "claude" then
		return doingNow
	end
	local backend = Backends:Get(session.Backend)
	local name = if backend then backend.Name else session.Backend
	local over = utf8.offset(name, AGENT_MAX + 1)
	if over and over <= #name then
		name = string.sub(name, 1, (utf8.offset(name, AGENT_MAX) :: number) - 1) .. "…"
	end
	if not doingNow then
		return text(name, "t3")
	end
	return spans({ text(name .. " · ", "t3"), doingNow })
end

local function where(t: Info, here: boolean): Node
	if here then
		return text(if t.Windows > 1 then "here +" .. (t.Windows - 1) else "here", "accent")
	elseif t.Windows > 0 then
		return text(t.Windows .. (if t.Windows == 1 then " window" else " windows"), "t2")
	end
	return text(M.folder(t.Session.Cwd), "t3")
end

--- A subagent's glyph, by its state.
function M.agentGlyph(state: SubagentState): Node
	if state == "running" then
		return UI.Spinner({ Preset = "spinner", Color = "agent" })
	elseif state == "waiting" then
		return text("◆", "accent", true)
	elseif state == "done" then
		return text("✓", "ok")
	end
	return text("×", "err")
end

local function agentRow(use: Use, sid: string, agent: Subagent, depth: number): TableRow
	local state = use(agent.State)
	local live = state == "running" or state == "waiting"
	local doingNow: Node
	if state == "waiting" then
		doingNow = asks(use(agent.Action))
	elseif live then
		local action = use(agent.Action)
		doingNow = if action then spans(doing(action)) else text("starting", "t3")
	elseif state == "failed" then
		doingNow = text(use(agent.Result) or "failed", "err")
	else
		doingNow = text(use(agent.Result) or "done", "t3")
	end
	local at = if live then agent.StartedAtMs else (use(agent.EndedAtMs) or agent.StartedAtMs)
	return {
		Id = "a:" .. sid .. ":" .. agent.Id,
		Depth = depth,
		Glyph = M.agentGlyph(state),
		Cells = {
			name = text(agent.Name, if live then "t1" else "t2"),
			now = doingNow,
			time = UI.Time({ AtMs = at, Format = "ago", Color = "t3" }),
		},
	}
end

-- The threads in groups, each group where its first thread is: headings
-- and threads in order. Nil with fewer than two groups.
type Item = { Heading: { Key: string, Label: string, Count: number }?, Info: Info?, Index: number }

local function grouped(list: { Info }, groups: { [string]: Group }?): { Item }?
	if not groups then
		return nil
	end
	-- Each chat's group: the first by name that lists it.
	local names = {}
	for name in groups do
		table.insert(names, name)
	end
	table.sort(names)
	local of: { [string]: string } = {}
	for _, name in names do
		for _, chat in groups[name].Chats do
			if of[chat] == nil then
				of[chat] = name
			end
		end
	end
	local order: { string } = {}
	local members: { [string]: { Item } } = {}
	for i, t in list do
		local key = if t.ChatId then of[t.ChatId] or "" else ""
		if not members[key] then
			members[key] = {}
			table.insert(order, key)
		end
		table.insert(members[key], { Info = t, Index = i })
	end
	if #order < 2 then
		return nil
	end
	local items: { Item } = {}
	for _, key in order do
		local label = if key == "" then "other" else key
		table.insert(items, { Heading = { Key = key, Label = label, Count = #members[key] }, Index = 0 })
		for _, item in members[key] do
			table.insert(items, item)
		end
	end
	return items
end

--- The rows for a window showing `here`, and the row the list opens on:
--- the first thread that needs you, else the thread after this one, else
--- the first thread. `unfolded` holds the threads whose finished
--- subagents are shown.
function M.rows(
	use: Use,
	sessions: { Session },
	here: Session?,
	unfolded: { [string]: boolean },
	groups: { [string]: Group }?
): ({ TableRow }, string?)
	local all: { Info } = {}
	for _, session in sessions do
		table.insert(all, info(use, session))
	end
	local list, hasHere = ordered(all, here)
	local items: { Item } = grouped(list, groups) or {}
	if #items == 0 then
		for i, t in list do
			table.insert(items, { Info = t, Index = i })
		end
	end
	local rows: { TableRow } = {}
	local start: string? = nil
	for i, t in list do
		if needsYou(t, hasHere and i == 1) then
			start = "t:" .. t.Session.Id
			break
		end
	end
	if start == nil and hasHere and list[2] then
		start = "t:" .. list[2].Session.Id
	end
	for _, item in items do
		local heading = item.Heading
		if heading then
			table.insert(rows, {
				Id = "g:" .. heading.Key,
				Heading = true,
				Cells = {
					name = text(heading.Label, "t2", true),
					where = text(heading.Count .. (if heading.Count == 1 then " thread" else " threads"), "t3"),
				},
			})
			continue
		end
		local t = item.Info :: Info
		local sid = t.Session.Id
		local isHere = hasHere and item.Index == 1
		local background = t.Session.Background
		local name = if background then background.Name elseif t.Title ~= "" then t.Title else nil
		local doingNow = onAgent(t.Session, now(t))
		table.insert(rows, {
			Id = "t:" .. sid,
			Mark = if isHere then text("▶", "accent") else nil,
			Glyph = glyph(t),
			Dim = t.State == "dormant",
			Cells = {
				name = if name then text(name, if isHere then "t0b" else "t1", isHere) else text("new chat", "t3"),
				where = where(t, isHere),
				now = doingNow or "",
				time = UI.Time({ AtMs = t.SinceMs, Format = "ago", Color = "t3" }),
			},
		})
		-- A dormant thread runs nothing: no subagents.
		if t.State ~= "dormant" then
			local done, failed, finished = 0, 0, {}
			for _, agent in use(Agents:For(t.Session)) do
				local state = use(agent.State)
				if state == "running" or state == "waiting" then
					table.insert(rows, agentRow(use, sid, agent, 1))
				else
					table.insert(finished, agent)
					if state == "done" then
						done += 1
					else
						failed += 1
					end
				end
			end
			if #finished > 0 then
				local open = unfolded[sid] == true
				local label = { text(done .. " done", "t2") }
				if failed > 0 then
					table.insert(label, text(" · ", "t4"))
					table.insert(label, text(failed .. " failed", "err"))
				end
				if open then
					table.insert(label, text(" ▾", "t3"))
				end
				table.insert(rows, {
					Id = "f:" .. sid,
					Depth = 1,
					Glyph = text("✓", "ok"),
					Cells = { name = spans(label) },
				})
				if open then
					for _, agent in finished do
						table.insert(rows, agentRow(use, sid, agent, 2))
					end
				end
			end
		end
	end
	if start == nil then
		for _, row in rows do
			if not row.Heading then
				start = row.Id
				break
			end
		end
	end
	return rows, start
end

return M
