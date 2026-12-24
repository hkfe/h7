--!strict
-- backend: /backend [id] carries on in this folder with another coding
-- agent (claude, codex, gemini, opencode, or one config.toml names).
--
-- Without an argument it opens a list of the agents, the current one
-- marked and those turned off saying why; `/backend codex` switches at
-- once. Switching opens a new, empty thread on that agent in this
-- thread's folder and shows it; nothing of this chat is carried over.
-- The new thread is named `<this thread's title> · <agent>`. Between
-- Claude Code and Codex it keeps this thread's permission mode (plan
-- mode too), unless approvals are off; an ACP agent names its own modes,
-- so a thread on or from one starts in the agent's default. This thread
-- is kept: it stays in the thread list, and a turn that is running
-- finishes in the background.
--
-- Agents are turned on in config.toml's [backends].

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Backends = h7:GetService("Backends")

local SEP = " · "

-- The last part of a folder path, either separator.
local function folderName(cwd: string): string
	return string.match(cwd, "([^/\\]+)[/\\]*$") or cwd
end

-- The backend `wanted` is, by id or name, ignoring case, else nil.
local function find(backends: { BackendInfo }, wanted: string): BackendInfo?
	local lower = string.lower(wanted)
	for _, b in backends do
		if string.lower(b.Id) == lower or string.lower(b.Name) == lower then
			return b
		end
	end
	return nil
end

local function ids(backends: { BackendInfo }): string
	local out = {}
	for _, b in backends do
		table.insert(out, b.Id)
	end
	return table.concat(out, ", ")
end

local function nameOf(backends: { BackendInfo }, id: string): string
	local b = find(backends, id)
	return if b then b.Name else id
end

-- The new thread's name: this thread's title, or its folder's name, with
-- the agent after it. A title that already ends with an agent (from an
-- earlier switch) loses that one first.
local function threadName(session: Session, backends: { BackendInfo }, backend: BackendInfo): string
	local title = session.Title:Get()
	local base = if title ~= "" then title else folderName(session.Cwd)
	for _, b in backends do
		local tail = SEP .. b.Name
		if #base > #tail and string.sub(base, -#tail) == tail then
			base = string.sub(base, 1, #base - #tail)
			break
		end
	end
	return base .. SEP .. backend.Name
end

-- What H7 said, without its error code: "h7/unavailable: why" is "why".
local function reason(err: any): string
	local text = tostring(err)
	return string.match(text, "h7/[%w_]+: ([^\n]*)") or text
end

local function switch(win: Window, session: Session, backends: { BackendInfo }, backend: BackendInfo)
	local from = session.Backend
	if backend.Id == from then
		UI:Toast(win, "already on " .. backend.Name)
		return
	end
	if not backend.Enabled then
		UI:Toast(win, backend.Name .. " is off: " .. (backend.Why or "turn it on in config.toml's [backends]"), "warn")
		return
	end
	-- Read before the switch. A turn waiting on an approval is running too.
	local state = session.State:Get()
	local busy = state == "busy" or state == "waiting"
	local ok, err = pcall(function()
		win:SwitchBackend(session, backend.Id, { Name = threadName(session, backends, backend) })
	end)
	if not ok then
		UI:Toast(win, "backend: " .. reason(err), "warn")
		return
	end
	local previous = nameOf(backends, from)
	if busy then
		UI:Toast(win, previous .. " keeps working in the background; that chat stays in the thread list")
	else
		UI:Toast(win, "now on " .. backend.Name .. "; the " .. previous .. " chat stays in the thread list")
	end
end

local function describe(backend: BackendInfo): string
	local parts = {}
	if not backend.Enabled then
		table.insert(parts, "off: " .. (backend.Why or "turn it on in config.toml"))
	end
	if backend.Experimental then
		table.insert(parts, "experimental")
	end
	return table.concat(parts, "; ")
end

-- ---------------------------------------------------------------- the list

type Pick = {
	session: Session,
	backends: { BackendInfo },
	selected: Value<string?>,
}

-- The list open in each window.
local picks: { [number]: Pick } = {}
local picker: Openable

local function choose(win: Window, index: number?)
	local pick = picks[win.Id]
	if not pick then
		return
	end
	local chosen: BackendInfo? = nil
	if index then
		chosen = pick.backends[index]
	else
		local id = pick.selected:Get()
		for _, b in pick.backends do
			if b.Id == id then
				chosen = b
			end
		end
	end
	if not chosen then
		return
	end
	picks[win.Id] = nil
	picker:Close(win)
	switch(win, pick.session, pick.backends, chosen)
end

local keys: SurfaceKeys = {
	enter = {
		Desc = "switch",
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
	Width = 72,
	Footer = "↑↓ or 1-9 choose · enter switch · esc cancel",
	Keys = keys,
	Render = function(_scope: Scope, win: Window, props: any): Rendered
		local pick = picks[win.Id]
		if not pick then
			return nil
		end
		local items: { ListItem } = {}
		for i, b in pick.backends do
			local current = b.Id == props.current
			local parts = {
				UI.Text({ Text = i .. ".", Color = "t3" }),
				UI.Text({
					Text = b.Name,
					Color = if current then "accent" elseif b.Enabled then "t1" else "t3",
					Bold = current,
				}),
			}
			local about = describe(b)
			if about ~= "" then
				table.insert(parts, UI.Text({ Text = about, Color = "t3" }))
			end
			if current then
				table.insert(parts, UI.Text({ Text = "(current)", Color = "accent" }))
			end
			local item: ListItem = { Id = b.Id, Content = UI.Row({ Gap = 1, Children = parts }) }
			table.insert(items, item)
		end
		return UI.Column({
			Children = {
				UI.Text({ Text = "coding agent", Color = "t2" }),
				UI.List({ Items = items, Selected = pick.selected }),
			},
		})
	end,
})
-- Esc closed it.
picker.Closed:Connect(function(win: Window)
	if not picker:IsOpen(win):Get() then
		picks[win.Id] = nil
	end
end)

-- ---------------------------------------------------------------- the command

Input:Command({
	Name = "backend",
	Description = "Carry on in this folder with another coding agent: /backend [id]",
	Args = "[id]",
	Run = function(inv: Invocation)
		local session = inv.Session
		if not session then
			UI:Toast(inv.Window, "backend: open a thread first", "warn")
			return
		end
		local backends = Backends.All:Get()
		local wanted = string.match(inv.Args, "^%s*(.-)%s*$") or ""
		if wanted ~= "" then
			local backend = find(backends, wanted)
			if not backend then
				UI:Toast(inv.Window, "backend: unknown '" .. wanted .. "'; one of " .. ids(backends), "warn")
				return
			end
			switch(inv.Window, session, backends, backend)
			return
		end
		local current = session.Backend
		picks[inv.Window.Id] = {
			session = session,
			backends = backends,
			selected = h7.Root:Value(
				if find(backends, current) then current else (if backends[1] then backends[1].Id else nil)
			),
		}
		picker:Open(inv.Window, { current = current })
	end,
})
