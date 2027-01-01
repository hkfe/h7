--!strict
-- manager: the Plugins panel. Every plugin this H7 holds and its state,
-- problems first, with what went wrong and what to do; a button shows a
-- plugin's last log lines, and /manager card <name> its trust card
-- (plugin API v3 17.3): what it may do and what checked it.
--
--   Plugins            running 12 · lazy 3 · broken 1
--   my-weather: repeated errors (h7/plugin_error) · /plugin reload my-weather
--   my-weather: refused net:api.example.com x312: list "api.example.com" in hosts ...
--   git: health error: not logged in (git/no_login) · run git login
--   zed: name collision (command /deploy): plugin:alpha keeps it, not plugin:zed
--   Name    Version  Status   Origin    Restarts
--
-- Installing, updating, removing and reloading stay with /plugin, which
-- the server runs itself: plugins cannot change plugins on H7 0.6.

local Plugins = h7:GetService("Plugins")
local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Rows = require("./rows")

local PANEL = "plugins"
-- Log lines shown for one plugin.
local LOG_LINES = 20

local view = {
	list = {} :: { PluginsPluginInfo },
	err = nil :: string?,
	logOf = nil :: string?,
	log = {} :: { PluginsLogLine },
	logErr = nil :: string?,
	cardOf = nil :: string?,
}

local function draw()
	local elements: { any } = {}
	local function add(e: any)
		table.insert(elements, e)
	end
	if view.err then
		add({ Id = "error", Kind = "text", Text = "Could not read the plugins: " .. view.err, Tone = "error" })
	else
		local list = Rows.sorted(view.list)
		add({ Id = "summary", Kind = "text", Text = if #list == 0 then "No plugins." else Rows.summary(list) })
		local problems = {}
		for _, p in list do
			local problem = Rows.problem(p)
			if problem then
				table.insert(problems, { Label = p.Name, Detail = problem })
			end
			for _, line in Rows.refusals(p) do
				table.insert(problems, { Label = p.Name, Detail = line })
			end
			for _, line in Rows.conflicts(p) do
				table.insert(problems, { Label = p.Name, Detail = line })
			end
			for _, line in Rows.health(p) do
				table.insert(problems, { Label = p.Name, Detail = line })
			end
		end
		if #problems > 0 then
			add({ Id = "problems", Kind = "list", Items = problems })
		end
		if #list > 0 then
			local rows = {}
			for i, p in list do
				if i > 256 then
					break
				end
				table.insert(rows, Rows.row(p))
			end
			add({
				Id = "plugins",
				Kind = "table",
				Columns = { "Name", "Version", "Status", "Origin", "Restarts" },
				Rows = rows,
			})
		end
		-- A log button for each problem, then "Read again".
		local buttons = 0
		for _, p in list do
			if Rows.hasLog(p) and buttons < 8 then
				buttons += 1
				add({
					Id = "log-" .. p.Name,
					Kind = "button",
					Label = "Log: " .. p.Name,
					Command = "manager",
					Args = "log " .. p.Name,
				})
			end
		end
	end
	add({ Id = "again", Kind = "button", Label = "Read again", Command = "manager", Args = "" })
	if view.cardOf then
		add({ Id = "card-title", Kind = "text", Text = "Trust card of " .. view.cardOf, Tone = "dim" })
		local found: PluginsPluginInfo? = nil
		for _, p in view.list do
			if p.Name == view.cardOf then
				found = p
			end
		end
		local lines = if found then Rows.card(found) else {}
		if #lines == 0 then
			add({ Id = "card-empty", Kind = "text", Text = "No trust card for it.", Tone = "dim" })
		else
			add({ Id = "card", Kind = "list", Items = lines })
		end
	end
	if view.logOf then
		add({ Id = "log-title", Kind = "text", Text = "Last log lines of " .. view.logOf, Tone = "dim" })
		if view.logErr then
			add({ Id = "log-error", Kind = "text", Text = view.logErr, Tone = "error" })
		elseif #view.log == 0 then
			add({ Id = "log-empty", Kind = "text", Text = "Nothing in its log.", Tone = "dim" })
		else
			local items = {}
			local from = math.max(1, #view.log - LOG_LINES + 1)
			for i = from, #view.log do
				local line = view.log[i]
				table.insert(items, { Label = line.Level, Detail = string.sub(line.Text, 1, 400) })
			end
			add({ Id = "log", Kind = "list", Items = items })
		end
	end
	UI:SetPanel(PANEL, { Title = "Plugins", Elements = elements })
end

-- Reads are numbered: only the newest one draws.
local serial = 0

local function read()
	serial += 1
	local mine = serial
	Tasks:Spawn(function()
		local list, err = Plugins:List():Await()
		if mine ~= serial then
			return
		end
		view.list = list or {}
		view.err = if err then err.message else nil
		draw()
	end)
end

local function readLog(name: string)
	view.logOf, view.log, view.logErr = name, {}, nil
	draw()
	Tasks:Spawn(function()
		local lines, err = Plugins:Log(name):Await()
		if view.logOf ~= name then
			return
		end
		view.log = lines or {}
		view.logErr = if err then err.message else nil
		draw()
	end)
end

-- "manager": read again; "manager log <name>": also show its log;
-- "manager card <name>": also show its trust card. Each opens the panel
-- in the window that ran it.
Input:Command("manager", function(inv)
	local args = inv.Args or ""
	local name = string.match(args, "^%s*log%s+(%S+)%s*$")
	if name then
		readLog(name)
	else
		view.logOf = nil
	end
	view.cardOf = string.match(args, "^%s*card%s+(%S+)%s*$")
	read()
	inv:Open("panel." .. PANEL)
end)

-- A plugin started or stopped: read again, once for a burst.
local again = Tasks:Debounce(500, read)
Plugins.Started:Connect(function()
	again()
end)
Plugins.Stopped:Connect(function()
	again()
end)

draw()
read()
