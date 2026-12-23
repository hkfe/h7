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
-- This part has the tabs, the lists (Installed, Browse, Updates) with
-- their keys, and each plugin's detail page. Profile, Logs and dev mode
-- come next.

local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Plugins = h7:GetService("Plugins")
local Rows = require("./rows")
local Page = require("./page")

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
	profile = "? help  q close",
	logs = "? help  q close",
}
local HELP = {
	"tab/shift+tab or 1-5  switch tabs",
	"/  filter as you type, enter ends it",
	"d  turn on or off   u / U  update one / all   x x  remove",
	"r  reload (Installed) or read the registry again   i  install (Browse)",
	"enter  the detail page   s  settings   c  check   l  log",
	"q or esc  close",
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
}

-- Shared by every window: the registry and the running jobs.
local registry: Value<{ RegistryEntry }?> = h7.Root:Value(nil :: { RegistryEntry }?)
local registryError: Value<string?> = h7.Root:Value(nil :: string?)
local reading = false
-- Asked for while a read was out: read once more when it is back.
local again = false
local jobs: Value<{ Running }> = h7.Root:Value({} :: { Running })
-- The last thing a key or a job said, under the list.
local note: Value<string?> = h7.Root:Value(nil :: string?)

local views: { [number]: View } = {}

type PageOpts = Page.PageOpts
-- Set below: open the selected item's detail page.
local openFrom: (view: View, opts: PageOpts?) -> ()

local function readRegistry()
	if reading then
		again = true
		return
	end
	reading = true
	Plugins:Registry():Then(function(list: { RegistryEntry }?, err: H7Error?)
		reading = false
		if err or not list then
			registry:Set(nil)
			registryError:Set(if err then err.message or err.code else "no answer")
		else
			local sorted = table.clone(list)
			table.sort(sorted, function(a: RegistryEntry, b: RegistryEntry): boolean
				return a.Name < b.Name
			end)
			registry:Set(sorted)
			registryError:Set(nil)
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
			Confirm = nil,
		}
		views[win.Id] = view
	end
	return view
end

-- The items a tab lists, filtered: PluginInfo for Installed, RegistryEntry
-- for Browse and Updates. `use` reads a value (a Computed's, or :Get()).
local function itemsOf(use: Use, view: View, tab: string): { any }
	local words = use(view.Filter)
	if tab == "installed" then
		return Rows.filter(Rows.installed(use(Plugins.All)), words)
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
		x = x:Get()
	end
	return x
end

-- The item the keys act on: the selected one, else the first.
local function current(view: View): any?
	local tab = view.Tab:Get()
	local items = itemsOf(peek :: any, view, tab)
	local id = view.Selected[tab] and view.Selected[tab]:Get()
	for _, item in items do
		if item.Name == id then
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
			local why = if step == "declined" then "declined" else job.Error:Get() or step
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
	track(verb, name, begin())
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

local function updateRow(e: RegistryEntry): TableRow
	return {
		Id = e.Name,
		Cells = {
			name = e.Name,
			change = (e.Installed or "?") .. " → " .. e.Version,
			note = UI.Text({ Text = e.Note or "", Color = "t2" }),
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
	if words ~= "" then
		return "No plugin matches “" .. words .. "”."
	elseif tab == "updates" then
		return "Every plugin is up to date."
	end
	return "No plugins."
end

local function list(use: Use, view: View, tab: string): Node
	if tab == "profile" or tab == "logs" then
		return UI.Text({ Text = "Not in this version yet.", Color = "t3" })
	end
	if tab ~= "installed" and not use(registry) then
		local err = use(registryError)
		if err then
			return UI.Text({ Text = "The registry could not be read: " .. err .. ". r tries again.", Color = "err" })
		end
		return UI.Text({ Text = "Reading the registry…", Color = "t3" })
	end
	local items = itemsOf(use, view, tab)
	local rows: { TableRow } = {}
	local columns = INSTALLED_COLUMNS
	for _, item in items do
		if tab == "installed" then
			table.insert(rows, installedRow(item))
		elseif tab == "browse" then
			table.insert(rows, browseRow(item))
		else
			table.insert(rows, updateRow(item))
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
							UI.Text({ Text = step, Color = "t2" }),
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
	table.insert(children, UI.Text({ Text = FOOTERS[tab], Color = "t3" }))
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
	if not listed and not entries then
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
	local started: { Job } = Plugins:Update()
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
	Plugins:Enable(p.Name, on)
	note:Set(p.Name .. (if on then " turned on" else " turned off"))
end

local function toggle(view: View)
	onTab(view, "installed", toggleInfo)
end

-- Called from a key's Run, which cannot wait (h7/not_async): Then, not
-- Await.
local function reloadNamed(name: string)
	Plugins:Reload(name):Then(function(ok: boolean?, err: H7Error?)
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
	onTab(view, "browse", installEntry)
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

-- From a list: the selected item's page.
openFrom = function(view: View, opts: PageOpts?)
	local tab = view.Tab:Get()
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
		view.Filtering:Set(true)
	end),
	enter = key("details, or end the filter", function(view: View)
		if view.Filtering:Get() then
			view.Filtering:Set(false)
		else
			openFrom(view)
		end
	end),
	backspace = key("delete a filter character", function(view: View)
		if view.Filtering:Get() then
			local words = view.Filter:Get()
			view.Filter:Set(string.sub(words, 1, (utf8.offset(words, -1) or 1) - 1))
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
		openFrom(view, { Log = true })
	end),
	s = key("settings", function(view: View)
		openFrom(view, { Settings = true })
	end),
	c = key("check", function(view: View)
		openFrom(view, {})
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
		note:Set(nil)
		readRegistry()
		Page.close(win)
		screen:Open(win)
	end,
})
