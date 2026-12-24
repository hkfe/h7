--!strict
-- /plugins: every plugin, full screen, in the style of lazy.nvim.
--
--   h7 plugins
--   [Installed 5] Browse 4  Updates 1  Profile  Logs
--   / filter
--   ▶ ✗ my-weather  0.2.1  community   off       —       repeated errors
--     ● agents      0.5.0  ◆ official  loaded    4.1 ms  threads list, plan, subagent cards
--     ○ usage       0.5.0  ◆ official  lazy      —       /usage: tokens and costs
--   updating agents  ▰▰▱▱▱▱ verifying
--   u update  U update all  x remove  d on/off  r reload  / filter  ? help  q close
--
-- The tabs, the lists (Installed, Browse, Updates) with their keys, each
-- plugin's detail page (page.luau), and the Profile and Logs tabs.

local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Plugins = h7:GetService("Plugins")
local Rows = require("./rows")
local Page = require("./page")
local Profile = require("./profile")
local Logs = require("./logs")
local Served = require("./served")
local Detail = require("./detail")

local TABS = { "installed", "browse", "updates", "profile", "logs" }
local TITLES: { [string]: string } = {
	installed = "Installed",
	browse = "Browse",
	updates = "Updates",
	profile = "Profile",
	logs = "Logs",
}
local FOOTERS: { [string]: string } = {
	installed = "enter details  u update  U update all  x remove  d on/off  r reload  / filter  ? help  q close",
	browse = "enter details  i install  r refresh  / filter  ? help  q close",
	updates = "enter notes  u update  U update all  / filter  ? help  q close",
	profile = "enter slowest handlers  o sort (load/total/p95/heap)  l log  / filter  ? help  q close",
	logs = "enter open  e errors  w warnings  i info  / filter  ? help  q close",
}
local HANDLERS_FOOTER = "l log  backspace back  q close"
-- Browse and Updates, when this H7 does not serve the registry to plugins.
local UNSERVED: { [string]: string } = {
	browse = "Browsing the registry here is not available in this H7 yet. In a terminal, h7 plugin search <words> finds plugins and h7 plugin install <name> installs one.",
	updates = "Listing updates here is not available in this H7 yet. U updates every plugin that has one; on Installed, u updates the selected one.",
}
local HELP = {
	"tab/shift+tab or 1-5  switch tabs",
	"/  filter as you type, enter ends it",
	"d  turn on or off   u / U  update one / all   x x  remove",
	"r  reload (Installed) or read the registry again   i  install (Browse)",
	"enter  the detail page   s  settings   c  check   l  log   p  profile",
	"o  sort Profile   e / w / i  only errors, warnings or info (Logs)",
	"backspace  leave the slowest handlers   esc  close",
	"q  close",
}

-- A Job's steps before it ends, for its progress bar.
local STEPS = { "fetching", "verifying", "checking", "confirming", "installing", "loading" }
local VERBS: { [string]: { Doing: string, Done: string, Not: string } } = {
	Install = { Doing = "installing", Done = "installed", Not = "not installed" },
	Update = { Doing = "updating", Done = "updated", Not = "not updated" },
	Remove = { Doing = "removing", Done = "removed", Not = "not removed" },
}

type Running = { Verb: string, Job: Job }

type View = {
	Scope: Scope,
	Win: Window,
	Tab: Value<string>,
	Filter: Value<string>,
	Filtering: Value<boolean>,
	Help: Value<boolean>,
	-- The selected row of each tab.
	Selected: { [string]: Value<string?> },
	-- The plugin a first x picked; a second x on it removes it.
	Confirm: string?,
	-- Profile: the sort, and the plugin whose slowest handlers show.
	Sort: Value<string>,
	Handlers: Value<string?>,
	HandlerSel: Value<string?>,
	-- Logs: the level shown ("all" or a Level), and a log per level.
	Level: Value<string>,
	Logs: { [string]: ReadValue<{ LogEntry }> },
}

-- Shared by every window: the registry and the running jobs.
local registry: Value<{ RegistryEntry }?> = h7.Root:Value(nil :: { RegistryEntry }?)
local registryError: Value<string?> = h7.Root:Value(nil :: string?)
local reading = false
-- Asked for while a read was out: read once more when it is back.
local again = false
local jobs: Value<{ Running }> = h7.Root:Value({} :: { Running })
-- What each update changes in its permissions, by "name@version": the
-- changes Plugins:Detail gave, or false when it gave none (no change, a
-- failed read, or an H7 that does not serve Detail). Read for the Updates
-- tab, once per version.
local changes: Value<{ [string]: { PermissionChange } | false }> =
	h7.Root:Value({} :: { [string]: { PermissionChange } | false })
local asking: { [string]: boolean } = {}
-- Every plugin's costs, once /plugins first runs.
local costs: ReadValue<{ [string]: PluginCost }>? = nil
-- The last thing a key or a job said, under the list.
local note: Value<string?> = h7.Root:Value(nil :: string?)

local views: { [number]: View } = {}

type PageOpts = Page.PageOpts
-- Set below: open the selected item's detail page.
local openFrom: (view: View, opts: PageOpts?) -> ()

local function changeId(e: RegistryEntry): string
	return e.Name .. "@" .. e.Version
end

-- Reads what each listed update changes in its permissions, for the
-- Updates tab's "new permissions" mark (spec 15.5).
local function readChanges()
	local entries = registry:Get()
	if not entries then
		return
	end
	for _, e in Rows.updates(entries) do
		local id = changeId(e)
		if changes:Get()[id] == nil and not asking[id] then
			asking[id] = true
			Served.after(function()
				return Plugins:Detail(e.Name, e.Version)
			end, function(d: PluginDetail?, _err: H7Error?)
				asking[id] = nil
				local now = table.clone(changes:Get())
				now[id] = if d and d.PermissionDiff and #d.PermissionDiff > 0 then d.PermissionDiff else false
				changes:Set(now)
			end)
		end
	end
end

local function readRegistry()
	if reading then
		again = true
		return
	end
	reading = true
	Served.after(function()
		return Plugins:Registry()
	end, function(list: { RegistryEntry }?, err: H7Error?)
		reading = false
		if err or not list then
			registry:Set(nil)
			registryError:Set(Served.text(err))
		else
			local sorted = table.clone(list)
			table.sort(sorted, function(a: RegistryEntry, b: RegistryEntry): boolean
				return a.Name < b.Name
			end)
			registry:Set(sorted)
			registryError:Set(nil)
			for _, view in views do
				if view.Tab:Get() == "updates" then
					readChanges()
					break
				end
			end
		end
		if again then
			again = false
			readRegistry()
		end
	end)
end

local function viewOf(win: Window): View
	local view = views[win.Id]
	if not view then
		local scope = h7.Root:Inner()
		local selected: { [string]: Value<string?> } = {}
		for _, tab in TABS do
			selected[tab] = scope:Value(nil :: string?)
		end
		view = {
			Scope = scope,
			Win = win,
			Tab = scope:Value("installed"),
			Filter = scope:Value(""),
			Filtering = scope:Value(false),
			Help = scope:Value(false),
			Selected = selected,
			Confirm = nil :: string?,
			Sort = scope:Value("load"),
			Handlers = scope:Value(nil :: string?),
			HandlerSel = scope:Value(nil :: string?),
			Level = scope:Value("all"),
			Logs = {},
		}
		views[win.Id] = view
		view.Tab.Changed:Connect(function(tab: string)
			if tab == "updates" then
				readChanges()
			end
		end)
	end
	return view
end

-- The log a level shows ("all" or a Level), read once per view: the
-- newest 500 lines (the most a LogQuery gives), which / then filters.
local function logOf(view: View, level: string): ReadValue<{ LogEntry }>
	local log = view.Logs[level]
	if not log then
		log = Plugins:Log(if level == "all" then { Limit = 500 } else { Level = level :: Level, Limit = 500 })
		view.Logs[level] = log
	end
	return log
end

-- The items a tab lists, filtered: PluginInfo for Installed, RegistryEntry
-- for Browse and Updates, a Profile.Row for Profile and a LogEntry for
-- Logs. `use` reads a value (a Computed's, or :Get()).
local function itemsOf(use: Use, view: View, tab: string): { any }
	local words = use(view.Filter)
	if tab == "installed" then
		return Rows.filter(Rows.installed(use(Plugins.All)), words)
	elseif tab == "profile" then
		return Rows.filter(Profile.rows(if costs then use(costs) else {}, use(view.Sort)), words)
	elseif tab == "logs" then
		local log = view.Logs[use(view.Level)]
		return Logs.filter(if log then use(log) else {}, words)
	end
	local entries = use(registry)
	if not entries then
		return {}
	end
	if tab == "browse" then
		return Rows.filter(entries, words)
	elseif tab == "updates" then
		return Rows.filter(Rows.updates(entries), words)
	end
	return {}
end

local function peek(x: any): any
	while type(x) == "table" and type(x.Get) == "function" do
		local get: any = x.Get
		x = get(x)
	end
	return x
end

-- A row's id in a tab's table.
local function idOf(tab: string, item: any): string
	return if tab == "logs" then tostring(item.Seq) else item.Name
end

-- The item the keys act on: the selected one, else the first.
local function current(view: View): any?
	local tab = view.Tab:Get()
	local items = itemsOf(peek :: any, view, tab)
	local id = view.Selected[tab] and view.Selected[tab]:Get()
	for _, item in items do
		if idOf(tab, item) == id then
			return item
		end
	end
	return items[1]
end

local function track(verb: string, name: string, job: Job)
	local list = table.clone(jobs:Get())
	table.insert(list, { Verb = verb, Job = job })
	jobs:Set(list)
	job.Done:Then(function(ok: boolean?, _err: H7Error?)
		local left = {}
		for _, running in jobs:Get() do
			if running.Job ~= job then
				table.insert(left, running)
			end
		end
		jobs:Set(left)
		local words = VERBS[verb]
		if ok then
			note:Set(name .. " " .. words.Done)
		else
			local step = job.Step:Get()
			local why = if step == "declined" then "declined, nothing changed" else job.Error:Get() or step
			note:Set(name .. " " .. words.Not .. ": " .. why)
		end
		readRegistry()
		Page.jobEnded(name)
	end)
end

-- What a running job does to name, or nil when none runs for it.
local function busy(name: string): string?
	for _, running in jobs:Get() do
		if running.Job.Name == name then
			return VERBS[running.Verb].Doing
		end
	end
	return nil
end

-- Starts a job for name unless one already runs for it.
local function start(verb: string, name: string, begin: () -> Job)
	local doing = busy(name)
	if doing then
		note:Set("Still " .. doing .. " " .. name)
		return
	end
	local job, why = Served.try(begin)
	if not job then
		note:Set(name .. " " .. VERBS[verb].Not .. ": " .. (why or "it failed"))
		return
	end
	track(verb, name, job)
end

-- Cells ----------------------------------------------------------------

local INSTALLED_COLUMNS: { Column } = {
	{ Key = "name", Title = "plugin", Min = 10, Max = 20 },
	{ Key = "version", Title = "version", Min = 5, Max = 9, Drop = 3 },
	{ Key = "tier", Title = "tier", Min = 9, Max = 12, Drop = 4 },
	{ Key = "state", Title = "state", Min = 6, Max = 13 },
	{ Key = "load", Title = "load", Min = 6, Drop = 2 },
	{ Key = "about", Title = "about", Min = 10, Flex = true, Drop = 1 },
}
local BROWSE_COLUMNS: { Column } = {
	{ Key = "name", Title = "plugin", Min = 10, Max = 20 },
	{ Key = "version", Title = "version", Min = 5, Max = 9, Drop = 2 },
	{ Key = "tier", Title = "tier", Min = 9, Max = 12, Drop = 3 },
	{ Key = "about", Title = "about", Min = 10, Flex = true, Drop = 1 },
}
local UPDATES_COLUMNS: { Column } = {
	{ Key = "name", Title = "plugin", Min = 10, Max = 20 },
	{ Key = "change", Title = "version", Min = 9, Max = 24 },
	{ Key = "note", Title = "note", Min = 10, Flex = true, Drop = 1 },
}

local function installedRow(p: PluginInfo): TableRow
	local r = Rows.installedRow(p)
	return {
		Id = r.Name,
		Glyph = UI.Text({ Text = r.Glyph, Color = r.Color }),
		Cells = {
			name = UI.Text({ Text = r.Name, Bold = r.Problem }),
			version = r.Version,
			tier = r.Tier,
			state = UI.Text({ Text = r.State, Color = r.Color }),
			load = r.Load,
			about = UI.Text({ Text = r.About, Color = if r.Problem then r.Color else "t2" }),
		},
	}
end

local function browseRow(e: RegistryEntry): TableRow
	return {
		Id = e.Name,
		Dim = e.Installed ~= nil,
		Cells = { name = e.Name, version = e.Version, tier = Rows.tier(e.Tier), about = e.Description },
	}
end

local PROFILE_COLUMNS: { Column } = {
	{ Key = "name", Title = "plugin", Min = 10, Max = 20 },
	{ Key = "load", Title = "load", Min = 6 },
	{ Key = "trigger", Title = "trigger", Min = 8, Max = 22, Drop = 3 },
	{ Key = "calls", Title = "calls", Min = 5 },
	{ Key = "p95", Title = "p95", Min = 6 },
	{ Key = "max", Title = "max", Min = 6, Drop = 2 },
	{ Key = "heap", Title = "heap", Min = 7, Drop = 4 },
	{ Key = "recomp", Title = "recomp/s", Min = 8, Drop = 1 },
}
local HANDLER_COLUMNS: { Column } = {
	{ Key = "entry", Title = "entry", Min = 10, Max = 30 },
	{ Key = "kind", Title = "kind", Min = 6, Max = 10, Drop = 2 },
	{ Key = "calls", Title = "calls", Min = 5 },
	{ Key = "p95", Title = "p95", Min = 6 },
	{ Key = "max", Title = "max", Min = 6 },
	{ Key = "total", Title = "total", Min = 6, Drop = 1 },
}
local LOG_COLUMNS: { Column } = {
	{ Key = "at", Title = "time", Min = 5, Max = 5 },
	{ Key = "level", Title = "level", Min = 5, Max = 5 },
	{ Key = "plugin", Title = "plugin", Min = 6, Max = 20, Drop = 1 },
	{ Key = "text", Title = "text", Min = 10, Flex = true },
}
local LEVEL_COLORS: { [string]: Token } = { error = "err", warn = "warn" }

local function profileRow(r: Profile.Row): TableRow
	return {
		Id = r.Name,
		Cells = {
			name = r.Name,
			load = r.Load,
			trigger = UI.Text({ Text = r.Trigger, Color = "t2" }),
			calls = r.Calls,
			p95 = r.P95,
			max = r.Max,
			heap = r.Heap,
			recomp = r.Recomputes,
		},
	}
end

local function logRow(e: LogEntry): TableRow
	local color = LEVEL_COLORS[e.Level]
	return {
		Id = tostring(e.Seq),
		Cells = {
			at = UI.Time({ AtMs = e.AtMs, Format = "clock", Color = "t3" }),
			level = UI.Text({ Text = e.Level, Color = color or "t2" }),
			plugin = e.Plugin,
			text = UI.Text({ Text = e.Text, Color = color }),
		},
	}
end

local function updateRow(e: RegistryEntry, diff: { PermissionChange } | false | nil): TableRow
	local cell = UI.Text({ Text = e.Note or "", Color = "t2" })
	local added = if diff then Detail.diff("permissions", diff) else nil
	if diff and added and Detail.asks(diff) then
		local children: { Node } = {}
		if e.Note and e.Note ~= "" then
			table.insert(children, cell)
		end
		table.insert(children, UI.Text({ Text = added .. "  H7 asks on update", Color = "warn" }))
		cell = UI.Row({ Gap = 2, Children = children })
	end
	return {
		Id = e.Name,
		Cells = {
			name = e.Name,
			change = (e.Installed or "?") .. " → " .. e.Version,
			note = cell,
		},
	}
end

-- Drawing --------------------------------------------------------------

-- While filtering, a Form holds the field, so it has the focus and takes
-- the typed keys: d, r or 1 go into the filter, not to the keys below.
local function filterLine(use: Use, view: View): Node
	local words = use(view.Filter)
	if use(view.Filtering) then
		local function done()
			view.Filtering:Set(false)
		end
		return UI.Form({
			Fields = { UI.TextField({ Label = "/", Value = view.Filter, Placeholder = "filter" }) },
			SubmitLabel = "done",
			OnSubmit = done,
			OnCancel = done,
		})
	elseif words ~= "" then
		return UI.Text({ Text = "/ " .. words })
	end
	return UI.Text({ Text = "/ filter", Color = "t3" })
end

local function emptyText(use: Use, view: View, tab: string): string
	local words = use(view.Filter)
	if tab == "logs" then
		local level = use(view.Level)
		if words ~= "" then
			return "No line matches “" .. words .. "”."
		elseif level ~= "all" then
			return "No " .. Logs.NAMES[level] .. "."
		end
		return "No log lines yet."
	elseif words ~= "" then
		return "No plugin matches “" .. words .. "”."
	elseif tab == "updates" then
		return "Every plugin is up to date."
	elseif tab == "profile" then
		return "No plugin has run yet."
	end
	return "No plugins."
end

-- Profile, with a plugin's slowest handlers open.
local function handlers(use: Use, view: View, name: string): Node
	local c = if costs then use(costs)[name] else nil
	local rows: { TableRow } = {}
	for _, e in if c then Profile.handlers(c) else {} do
		table.insert(rows, {
			Id = e.Kind .. ":" .. e.Name,
			Cells = {
				entry = e.Name,
				kind = UI.Text({ Text = e.Kind, Color = "t2" }),
				-- Each may be missing: H7 0.5.0 gives no TotalMs.
				calls = Profile.count((e :: any).Count),
				p95 = Rows.ms((e :: any).P95Ms),
				max = Rows.ms((e :: any).MaxMs),
				total = Rows.ms((e :: any).TotalMs),
			},
		})
	end
	return UI.Column({
		Children = {
			UI.Text({ Text = name .. ": slowest handlers", Bold = true }),
			UI.Table({
				Columns = HANDLER_COLUMNS,
				Rows = rows,
				Header = true,
				Selected = view.HandlerSel,
				Empty = "No handler has run yet.",
			}),
		},
	})
end

-- The line over the Profile or Logs table.
local function summary(use: Use, view: View, tab: string): Node?
	if tab == "profile" then
		local startup = Profile.startup(if costs then use(costs) else {})
		local sorted = "sorted by " .. use(view.Sort)
		return UI.Text({ Text = if startup then startup .. "  " .. sorted else sorted, Color = "t2" })
	end
	local level = use(view.Level)
	if level == "all" then
		return nil
	end
	local text = "only " .. Logs.NAMES[level] .. "  " .. Logs.key(level) .. " again shows every level"
	return UI.Text({ Text = text, Color = "t2" })
end

local function list(use: Use, view: View, tab: string): Node
	if tab == "profile" or tab == "logs" then
		if tab == "profile" then
			local name = use(view.Handlers)
			if name then
				return handlers(use, view, name)
			end
		end
		local rows: { TableRow } = {}
		for _, item in itemsOf(use, view, tab) do
			table.insert(rows, if tab == "profile" then profileRow(item) else logRow(item))
		end
		local children: { Node } = {}
		local top = summary(use, view, tab)
		if top then
			table.insert(children, top)
		end
		table.insert(
			children,
			UI.Table({
				Columns = if tab == "profile" then PROFILE_COLUMNS else LOG_COLUMNS,
				Rows = rows,
				Header = tab == "profile",
				Selected = view.Selected[tab],
				OnActivate = function(id: string)
					view.Selected[tab]:Set(id)
					openFrom(view)
				end,
				Empty = emptyText(use, view, tab),
			})
		)
		return UI.Column({ Children = children })
	end
	if tab ~= "installed" and not use(registry) then
		local err = use(registryError)
		if err == Served.UNAVAILABLE then
			return UI.Text({ Text = UNSERVED[tab], Color = "t2" })
		elseif err then
			return UI.Text({ Text = "The registry could not be read: " .. err .. ". r tries again.", Color = "err" })
		end
		return UI.Text({ Text = "Reading the registry…", Color = "t3" })
	end
	local items = itemsOf(use, view, tab)
	local rows: { TableRow } = {}
	local columns = INSTALLED_COLUMNS
	local diffs = if tab == "updates" then use(changes) else {}
	for _, item in items do
		if tab == "installed" then
			table.insert(rows, installedRow(item))
		elseif tab == "browse" then
			table.insert(rows, browseRow(item))
		else
			table.insert(rows, updateRow(item, diffs[changeId(item)]))
		end
	end
	if tab == "browse" then
		columns = BROWSE_COLUMNS
	elseif tab == "updates" then
		columns = UPDATES_COLUMNS
	end
	return UI.Table({
		Columns = columns,
		Rows = rows,
		Selected = view.Selected[tab],
		OnActivate = function(id: string)
			view.Selected[tab]:Set(id)
			openFrom(view)
		end,
		Empty = emptyText(use, view, tab),
	})
end

local function tabs(use: Use): { Tab }
	local out: { Tab } = {}
	local entries = use(registry)
	for _, id in TABS do
		local badge: string? = nil
		if id == "installed" then
			badge = tostring(#use(Plugins.All))
		elseif id == "browse" then
			badge = if entries then tostring(#entries) elseif use(registryError) then "?" else nil
		elseif id == "updates" and entries then
			local n = #Rows.updates(entries)
			badge = if n > 0 then tostring(n) else nil
		end
		table.insert(out, { Id = id, Title = TITLES[id], Badge = badge })
	end
	return out
end

local function band(use: Use): { Node }
	local out: { Node } = {}
	for _, running in use(jobs) do
		local step = use(running.Job.Step)
		local at = table.find(STEPS, step) or #STEPS
		table.insert(
			out,
			UI.Row({
				Gap = 2,
				Children = {
					UI.Text({ Text = VERBS[running.Verb].Doing .. " " .. running.Job.Name }),
					UI.Row({
						Gap = 1,
						Children = {
							UI.Progress({ Progress = at / #STEPS, Width = #STEPS, Color = "accent" }),
							UI.Text({
								Text = if step == "confirming" then "confirming: answer H7's prompt" else step,
								Color = if step == "confirming" then "warn" else "t2",
							}),
						},
					}),
				},
			})
		)
	end
	return out
end

local function render(use: Use, view: View): Node
	local tab = use(view.Tab)
	local children: { Node } = {
		UI.Tabs({
			Tabs = tabs(use),
			Selected = view.Tab,
			Content = UI.Column({ Children = { filterLine(use, view), list(use, view, tab) } }),
		}),
	}
	for _, line in band(use) do
		table.insert(children, line)
	end
	local said = use(note)
	if said then
		table.insert(children, UI.Text({ Text = said, Color = "t2" }))
	end
	if use(view.Help) then
		for _, line in HELP do
			table.insert(children, UI.Text({ Text = line, Color = "t2" }))
		end
	end
	local footer = if tab == "profile" and use(view.Handlers) then HANDLERS_FOOTER else FOOTERS[tab]
	table.insert(children, UI.Text({ Text = footer, Color = "t3" }))
	return UI.Column({ Children = children })
end

-- Keys -----------------------------------------------------------------

local screen: Openable

local function onTab(view: View, tab: string, fn: (item: any) -> ())
	if view.Tab:Get() ~= tab then
		return
	end
	local item = current(view)
	if item then
		fn(item)
	end
end

-- Update name. listed: it comes from the Updates list, so the registry
-- has a newer version; otherwise check that first.
local function updateNamed(name: string, listed: boolean)
	local entries = registry:Get()
	-- With no registry to check against, H7 finds out: the Job fails when
	-- there is no update.
	if not listed and not entries and registryError:Get() ~= Served.UNAVAILABLE then
		local err = registryError:Get()
		note:Set(
			if err then "The registry could not be read: " .. err .. ". r tries again." else "Reading the registry…"
		)
		return
	end
	if entries and not listed then
		local newer = false
		for _, e in Rows.updates(entries) do
			newer = newer or e.Name == name
		end
		if not newer then
			note:Set(name .. " has no update")
			return
		end
	end
	start("Update", name, function()
		return Plugins:Update(name)
	end)
end

local function update(view: View)
	local tab = view.Tab:Get()
	if tab ~= "installed" and tab ~= "updates" then
		return
	end
	local item = current(view)
	if item then
		updateNamed(item.Name, tab == "updates")
	end
end

local function updateAll()
	for _, running in jobs:Get() do
		if running.Verb == "Update" then
			note:Set("Still updating " .. running.Job.Name .. "; U works when it is done")
			return
		end
	end
	local started, why = Served.try(function(): { Job }
		return Plugins:Update()
	end)
	if not started then
		note:Set("Not updated: " .. (why or "it failed"))
		return
	end
	for _, job in started do
		track("Update", job.Name, job)
	end
	if #started == 0 then
		note:Set("Every plugin is up to date.")
	end
end

local function remove(view: View)
	onTab(view, "installed", function(p: PluginInfo)
		if view.Confirm == p.Name then
			view.Confirm = nil
			note:Set(nil)
			start("Remove", p.Name, function()
				return Plugins:Remove(p.Name)
			end)
		else
			view.Confirm = p.Name
			note:Set("x again removes " .. p.Name)
		end
	end)
end

local function toggleInfo(p: PluginInfo)
	local on = p.State == "disabled" or p.State == "off"
	local _, why = Served.try(function()
		Plugins:Enable(p.Name, on)
		return true
	end)
	if why then
		note:Set(p.Name .. (if on then " not turned on: " else " not turned off: ") .. why)
		return
	end
	note:Set(p.Name .. (if on then " turned on" else " turned off"))
end

local function toggle(view: View)
	onTab(view, "installed", toggleInfo)
end

-- Called from a key's Run, which cannot wait (h7/not_async): Then, not
-- Await.
local function reloadNamed(name: string)
	Served.after(function()
		return Plugins:Reload(name)
	end, function(ok: boolean?, err: H7Error?)
		if ok then
			note:Set(name .. " reloaded")
		else
			note:Set(name .. " did not reload: " .. (if err then err.message or err.code else "it failed"))
		end
	end)
end

local function reload(view: View)
	local tab = view.Tab:Get()
	if tab == "browse" or tab == "updates" then
		readRegistry()
		return
	end
	onTab(view, "installed", function(p: PluginInfo)
		reloadNamed(p.Name)
	end)
end

-- Logs: show only level, or every level when it already shows only it.
local function pickLevel(view: View, level: Level)
	local now = if view.Level:Get() == level then "all" else level
	logOf(view, now)
	view.Level:Set(now)
end

local function installEntry(e: RegistryEntry)
	if e.Installed then
		note:Set(e.Name .. " is installed")
		return
	end
	start("Install", e.Name, function()
		return Plugins:Install(e.Name)
	end)
end

local function install(view: View)
	if view.Tab:Get() == "logs" then
		pickLevel(view, "info")
		return
	end
	onTab(view, "browse", installEntry)
end

-- The installed version to describe on name's page; nil for a dev plugin
-- or one not installed (the registry's newest).
local function installedVersion(name: string): string?
	for _, p in Plugins.All:Get() do
		if p.Name == name and not p.Dev then
			return p.Version
		end
	end
	return nil
end

local function move(view: View, by: number)
	local at = table.find(TABS, view.Tab:Get()) or 1
	view.Tab:Set(TABS[(at - 1 + by) % #TABS + 1])
end

Page.setup({
	Note = note,
	Registry = registry,
	Band = band,
	Update = function(name: string)
		updateNamed(name, false)
	end,
	Toggle = toggleInfo,
	Reload = reloadNamed,
	Install = installEntry,
})

-- From Profile or Logs: enter on Profile opens the slowest handlers;
-- enter on Logs and l on either open the plugin's page at its log.
local function openInsight(view: View, tab: string, opts: PageOpts?)
	if opts and not (opts.Log and not opts.Settings) then
		return
	end
	local name = if tab == "profile" then view.Handlers:Get() else nil
	if not name then
		local item = current(view)
		if not item then
			return
		end
		name = if tab == "logs" then item.Plugin else item.Name
	end
	if tab == "profile" and not opts then
		if not view.Handlers:Get() then
			view.HandlerSel:Set(nil)
			view.Handlers:Set(name)
		end
		return
	end
	Page.open(view.Win, name :: string, installedVersion(name :: string), { Log = true })
end

-- From a list: the selected item's page.
openFrom = function(view: View, opts: PageOpts?)
	local tab = view.Tab:Get()
	if tab == "profile" or tab == "logs" then
		openInsight(view, tab, opts)
		return
	end
	if tab ~= "installed" and tab ~= "browse" and tab ~= "updates" then
		return
	end
	-- l also works on Updates, whose rows are installed plugins; s and c
	-- only on Installed.
	if opts and tab ~= "installed" and not (tab == "updates" and opts.Log and not opts.Settings) then
		return
	end
	local item = current(view)
	if not item then
		return
	end
	local version: string? = nil
	if tab == "installed" and not item.Dev then
		version = item.Version
	end
	Page.open(view.Win, item.Name, version, opts)
end

-- Every key but x forgets a pending remove.
local function key(desc: string, run: (view: View, win: Window) -> ()): { Desc: string, Run: (win: Window) -> () }
	return {
		Desc = desc,
		Run = function(win: Window)
			local view = viewOf(win)
			if view.Confirm then
				if note:Get() == "x again removes " .. view.Confirm then
					note:Set(nil)
				end
				view.Confirm = nil
			end
			run(view, win)
		end,
	}
end

local keys: SurfaceKeys = {
	tab = key("next tab", function(view: View)
		move(view, 1)
	end),
	["shift+tab"] = key("previous tab", function(view: View)
		move(view, -1)
	end),
	["/"] = key("filter", function(view: View)
		-- The slowest handlers are not filtered: / waits until backspace
		-- leaves them.
		if view.Tab:Get() == "profile" and view.Handlers:Get() then
			return
		end
		view.Filtering:Set(true)
	end),
	enter = key("details, or end the filter", function(view: View)
		if view.Filtering:Get() then
			view.Filtering:Set(false)
		else
			openFrom(view)
		end
	end),
	backspace = key("delete a filter character, or leave the slowest handlers", function(view: View)
		if view.Filtering:Get() then
			local words = view.Filter:Get()
			view.Filter:Set(string.sub(words, 1, (utf8.offset(words, -1) or 1) - 1))
		elseif view.Tab:Get() == "profile" and view.Handlers:Get() then
			view.Handlers:Set(nil)
		end
	end),
	d = key("turn on or off", toggle),
	u = key("update", update),
	U = key("update all", function(view: View)
		local tab = view.Tab:Get()
		if tab == "installed" or tab == "updates" then
			updateAll()
		end
	end),
	x = {
		Desc = "remove (press twice)",
		Run = function(win: Window)
			remove(viewOf(win))
		end,
	},
	r = key("reload, or read the registry again", reload),
	i = key("install", install),
	l = key("log", function(view: View)
		local opts: PageOpts = { Log = true }
		openFrom(view, opts)
	end),
	s = key("settings", function(view: View)
		local opts: PageOpts = { Settings = true }
		openFrom(view, opts)
	end),
	c = key("check", function(view: View)
		local opts: PageOpts = {}
		openFrom(view, opts)
	end),
	o = key("sort Profile", function(view: View)
		if view.Tab:Get() == "profile" then
			view.Sort:Set(Profile.nextSort(view.Sort:Get()))
		end
	end),
	p = key("profile this plugin", function(view: View)
		onTab(view, "installed", function(p: PluginInfo)
			view.Tab:Set("profile")
			view.HandlerSel:Set(nil)
			view.Handlers:Set(p.Name)
		end)
	end),
	e = key("only errors (Logs)", function(view: View)
		if view.Tab:Get() == "logs" then
			pickLevel(view, "error")
		end
	end),
	w = key("only warnings (Logs)", function(view: View)
		if view.Tab:Get() == "logs" then
			pickLevel(view, "warn")
		end
	end),
	["?"] = key("help", function(view: View)
		view.Help:Set(not view.Help:Get())
	end),
	q = key("close", function(_view: View, win: Window)
		screen:Close(win)
	end),
}
for n, id in TABS do
	keys[tostring(n)] = key(TITLES[id], function(view: View)
		view.Tab:Set(id)
	end)
end
-- While filtering, a key that is one character types it into the filter.
for name, spec in keys do
	if utf8.len(name) == 1 then
		local run = spec.Run
		spec.Run = function(win: Window)
			local view = viewOf(win)
			if view.Filtering:Get() then
				view.Filter:Set(view.Filter:Get() .. name)
				return
			end
			run(win)
		end
	end
end

screen = UI:Screen({
	Id = "plugins",
	Title = "h7 plugins",
	Keys = keys,
	Render = function(scope: Scope, win: Window): Rendered
		local view = viewOf(win)
		return scope:Computed(function(use: Use): Node
			return render(use, view)
		end)
	end,
})

screen.Closed:Connect(function(win: Window)
	local view = views[win.Id]
	if view then
		views[win.Id] = nil
		view.Scope:Destroy()
	end
end)

Input:Command({
	Name = "plugins",
	Description = "Every plugin: installed, in the registry, and their updates",
	Args = "[installed|browse|updates|profile|logs] [words]",
	Complete = function(partial: string): { string }
		local out = {}
		for _, id in TABS do
			if string.sub(id, 1, #partial) == partial then
				table.insert(out, id)
			end
		end
		return out
	end,
	Run = function(inv: Invocation)
		local win = inv.Window
		local view = viewOf(win)
		local first, rest = string.match(inv.Args, "^(%S*)%s*(.-)$")
		local tab = string.lower(first or "")
		if table.find(TABS, tab) then
			view.Tab:Set(tab)
			view.Filter:Set(rest or "")
		else
			view.Tab:Set("installed")
			view.Filter:Set(inv.Args)
		end
		view.Filtering:Set(false)
		view.Confirm = nil
		view.Handlers:Set(nil)
		view.Level:Set("all")
		logOf(view, "all")
		if not costs then
			costs = Plugins:Costs()
		end
		note:Set(nil)
		readRegistry()
		Page.close(win)
		screen:Open(win)
	end,
})
