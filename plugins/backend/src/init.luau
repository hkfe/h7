--!strict
-- backend: /backend [id] [--new] carries on in this thread with another
-- coding agent, or in a new thread on it.
--
-- `/backend codex` changes the agent under this thread, in place
-- (Session:Swap), and `/backend claude` changes it back. The thread keeps
-- its history, title, folder and cost, and the new agent gets the
-- conversation with the next message. Only Claude Code and Codex can do
-- that. H7 says in the thread what was done, so this plugin only speaks up
-- when nothing was.
--
-- `/backend codex --new` (the flag may come first too) opens a new, empty
-- thread on that agent in this thread's folder and shows it; nothing of
-- this chat is carried over. The new thread is named
-- `<this thread's title> · <agent>`. Between Claude Code and Codex it keeps
-- this thread's permission mode (plan mode too), unless approvals are off;
-- an ACP agent names its own modes, so a thread on or from one starts in
-- the agent's default. This thread is kept: it stays in the thread list,
-- and a turn that is running finishes in the background.
--
-- Without an agent it opens a list of them, the current one marked, each
-- saying what choosing it does, and those turned off saying why.
--
-- Agents are turned on in config.toml's [backends].

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Backends = h7:GetService("Backends")

local SEP = " · "
local USAGE = "/backend [id] [--new]"

-- The agents a thread can change between in place.
local IN_PLACE: { [string]: boolean } = { claude = true, codex = true }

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

-- Whether `backend` is one to change to. If not, says why.
local function usable(win: Window, session: Session, backend: BackendInfo): boolean
	if backend.Id == session.Backend then
		UI:Toast(win, "already on " .. backend.Name)
		return false
	end
	if not backend.Enabled then
		UI:Toast(win, backend.Name .. " is off: " .. (backend.Why or "turn it on in config.toml's [backends]"), "warn")
		return false
	end
	return true
end

-- Why this thread cannot go on with `backend` in place, or nil.
local function whyNot(session: Session, backends: { BackendInfo }, backend: BackendInfo): string?
	if not IN_PLACE[backend.Id] then
		return backend.Name .. " cannot take over a thread, only Claude Code and Codex can"
	end
	if not IN_PLACE[session.Backend] then
		return "a thread on "
			.. nameOf(backends, session.Backend)
			.. " cannot change its agent, only one on Claude Code or Codex can"
	end
	return nil
end

-- Another agent under this thread. H7 puts a notice in the thread when it
-- is done: only a refusal is told here.
local function swap(win: Window, session: Session, backends: { BackendInfo }, backend: BackendInfo)
	if not usable(win, session, backend) then
		return
	end
	local why = whyNot(session, backends, backend)
	if why then
		UI:Toast(win, "backend: " .. why .. ". /backend " .. backend.Id .. " --new opens a new, empty thread", "warn")
		return
	end
	session:Swap(backend.Id):Then(function(done: boolean?, err: H7Error?)
		if not done then
			UI:Toast(win, "backend: " .. (if err then err.message else "the agent was not changed"), "warn")
		end
	end)
end

-- A new, empty thread on another agent, shown in place of this one.
local function openNew(win: Window, session: Session, backends: { BackendInfo }, backend: BackendInfo)
	if not usable(win, session, backend) then
		return
	end
	local from = session.Backend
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

-- What the list says beside `backend`: what choosing it does, or why it
-- cannot be chosen.
local function describe(backend: BackendInfo, current: boolean, inPlace: boolean): string
	local parts = {}
	if not backend.Enabled then
		table.insert(parts, "off: " .. (backend.Why or "turn it on in config.toml"))
	elseif not current then
		table.insert(
			parts,
			if inPlace then "takes over this thread, conversation and all" else "opens a new, empty thread"
		)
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
	-- By backend id: whether choosing it changes this thread's agent. What
	-- the list said of each is what choosing it does.
	inPlace: { [string]: boolean },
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
	if pick.inPlace[chosen.Id] then
		swap(win, pick.session, pick.backends, chosen)
	else
		openNew(win, pick.session, pick.backends, chosen)
	end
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
	Width = 80,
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
			local about = describe(b, current, pick.inPlace[b.Id] == true)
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
				UI.Text({ Text = props.title, Color = "t2" }),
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

-- The agent and the flag in `args`, in any order. The third value is a
-- flag there is none of.
local function parse(args: string): (string, boolean, string?)
	local words = {}
	local new = false
	for word in string.gmatch(args, "%S+") do
		if word == "--new" then
			new = true
		elseif string.match(word, "^%-+%w") then
			return "", false, word
		else
			table.insert(words, word)
		end
	end
	-- A name may have spaces: "Claude Code".
	return table.concat(words, " "), new, nil
end

Input:Command({
	Name = "backend",
	Description = "Carry on in this thread with another coding agent: " .. USAGE,
	Args = "[id] [--new]",
	Run = function(inv: Invocation)
		local win = inv.Window
		local session = inv.Session
		if not session then
			UI:Toast(win, "backend: open a thread first", "warn")
			return
		end
		local wanted, new, unknown = parse(inv.Args)
		if unknown then
			UI:Toast(
				win,
				"backend: unknown flag '" .. unknown .. "'; use " .. USAGE .. ", where --new opens a new, empty thread",
				"warn"
			)
			return
		end
		local backends = Backends.All:Get()
		if wanted ~= "" then
			local backend = find(backends, wanted)
			if not backend then
				UI:Toast(win, "backend: unknown '" .. wanted .. "'; one of " .. ids(backends), "warn")
			elseif new then
				openNew(win, session, backends, backend)
			else
				swap(win, session, backends, backend)
			end
			return
		end
		local current = session.Backend
		local inPlace: { [string]: boolean } = {}
		for _, b in backends do
			inPlace[b.Id] = not new and whyNot(session, backends, b) == nil
		end
		picks[win.Id] = {
			session = session,
			backends = backends,
			inPlace = inPlace,
			selected = h7.Root:Value(
				if find(backends, current) then current else (if backends[1] then backends[1].Id else nil)
			),
		}
		picker:Open(win, {
			title = if new then "coding agent for a new thread" else "coding agent",
			current = current,
		})
	end,
})
