--!strict
-- The detail page (spec 15.3): one plugin's README and text captures,
-- settings, keys, permissions with their diff, install grants, health and
-- last log lines. enter on a list opens it; esc goes back.
--
--   h7 plugins › git 0.5.0  ◆ official
--   README                         Permissions
--   …                              Git (read)  Reads the git status
--   Settings  s to change          Health  c to re-run
--   Keys  enter to rebind          Log (last 5)  l for all
--   s settings  u update  d on/off  r reload  c check  l log  tab next pane  esc back

local UI = h7:GetService("UI")
local Plugins = h7:GetService("Plugins")
local Rows = require("./rows")
local Detail = require("./detail")
local Served = require("./served")

local M = {}

--- What the page shares with the lists: the note under them, the
--- registry, the jobs band, and the actions their keys run.
export type Ctx = {
	Note: Value<string?>,
	Registry: Value<{ RegistryEntry }?>,
	Band: (use: Use) -> { Node },
	Update: (name: string) -> (),
	Toggle: (p: PluginInfo) -> (),
	Reload: (name: string) -> (),
	Install: (e: RegistryEntry) -> (),
}

export type PageOpts = { Log: boolean?, Settings: boolean? }

local note: Value<string?>
local registry: Value<{ RegistryEntry }?>
local band: (use: Use) -> { Node }
local actions: Ctx

-- The settings form while it is open: a Value per field (a list of enum
-- items has a Value per choice in Picks instead), and what each held when
-- the form opened, so only changed keys are saved.
type SettingsEdit = {
	Scope: Scope,
	Rev: string,
	Fields: { SettingField },
	Values: { [string]: Value<any> },
	Picks: { [string]: { [string]: Value<boolean> } },
	Start: { [string]: any },
	-- Fields that can be left unset (no value and no default, or optional
	-- with no default): a number is typed as text, empty when unset, and
	-- an enum offers "(not set)" first, so the first value counts.
	Unset: { [string]: boolean },
	Error: Value<string?>,
	-- Shows the fields plugin.toml marks advanced.
	ShowAdvanced: Value<boolean>,
}

-- What an installed plugin's page follows live.
-- Settings, Keys and Grants are nil when this H7 does not serve them
-- (h7/unavailable): the page says so in their place.
type Live = {
	Settings: ReadValue<SettingsForm>?,
	Keys: ReadValue<{ Binding }>?,
	Grants: ReadValue<{ InstallGrant }>?,
	Last: ReadValue<{ LogEntry }>,
	All: ReadValue<{ LogEntry }>,
}

type Page = {
	Scope: Scope,
	Name: string,
	Win: Window,
	-- The version to describe; nil for the registry's newest.
	Version: string?,
	Detail: Value<PluginDetail?>,
	Error: Value<string?>,
	Health: Value<{ HealthCheck }?>,
	FullLog: Value<boolean>,
	-- "keys" or "grants": where enter and x act.
	Pane: Value<string>,
	KeySel: Value<string?>,
	GrantSel: Value<string?>,
	Edit: Value<SettingsEdit?>,
	Rebind: Value<Binding?>,
	RebindText: Value<string>,
	Live: Value<Live?>,
	-- The grant a first x picked; a second x revokes it.
	Confirm: string?,
	-- A dev plugin's state as last seen, to check it again when it reloads.
	Seen: string?,
	-- The newest Seq in the plugin's own log, to spot a new line.
	LogSeq: number,
	-- The newest Detail and Health requests: older replies are dropped.
	DetailReq: number,
	HealthReq: number,
}

local pages: { [number]: Page } = {}
local costs: ReadValue<{ [string]: PluginCost }>? = nil
local pageScreen: Openable

-- What changes in a dev plugin's entry when it reloads.
local function devState(p: PluginInfo?): string?
	if not p or not p.Dev then
		return nil
	end
	return p.State .. "\n" .. tostring(p.LoadMs) .. "\n" .. (p.Why or "")
end

local function installedInfo(list: { PluginInfo }, name: string): PluginInfo?
	for _, p in list do
		if p.Name == name then
			return p
		end
	end
	return nil
end

local function entryOf(entries: { RegistryEntry }?, name: string): RegistryEntry?
	for _, e in entries or {} do
		if e.Name == name then
			return e
		end
	end
	return nil
end

local function isOpen(page: Page): boolean
	return pages[page.Win.Id] == page
end

local function newestSeq(lines: { LogEntry }): number
	local seq = 0
	for _, line in lines do
		seq = math.max(seq, line.Seq)
	end
	return seq
end

local check: (page: Page) -> ()

-- Follow an installed plugin's settings, keys, grants and log.
local function follow(page: Page)
	if page.Live:Get() or not installedInfo(Plugins.All:Get(), page.Name) then
		return
	end
	local name = page.Name
	local all = Plugins:Log({ Plugin = name })
	page.LogSeq = newestSeq(all:Get())
	page.Live:Set({
		Settings = (Served.try(function(): ReadValue<SettingsForm>
			return Plugins:SettingsOf(name)
		end)),
		Keys = (Served.try(function(): ReadValue<{ Binding }>
			return Plugins:KeysOf(name, page.Win)
		end)),
		Grants = (Served.try(function(): ReadValue<{ InstallGrant }>
			return Plugins:Grants(name)
		end)),
		Last = Plugins:Log({ Plugin = name, Limit = 5 }),
		All = all,
	})
	-- A failed dev plugin runs nothing, so a new line in its log is a save
	-- that failed again. Its entry may not change, so check it here.
	page.Scope:Cleanup(all.Changed:Connect(function(lines: { LogEntry })
		local seq = newestSeq(lines)
		if seq <= page.LogSeq then
			return
		end
		page.LogSeq = seq
		local p = installedInfo(Plugins.All:Get(), name)
		if p and p.Dev and p.State == "failed" then
			check(page)
		end
	end))
end

local function loadDetail(page: Page)
	page.DetailReq += 1
	local req = page.DetailReq
	Served.after(function()
		return Plugins:Detail(page.Name, page.Version)
	end, function(d: PluginDetail?, err: H7Error?)
		if not isOpen(page) or req ~= page.DetailReq then
			return
		end
		if err or not d then
			page.Error:Set(Served.text(err))
		else
			page.Detail:Set(d)
			page.Error:Set(nil)
		end
	end)
end

check = function(page: Page)
	if not installedInfo(Plugins.All:Get(), page.Name) then
		return
	end
	page.Health:Set(nil)
	page.HealthReq += 1
	local req = page.HealthReq
	Served.after(function()
		return Plugins:Health(page.Name)
	end, function(checks: { HealthCheck }?, err: H7Error?)
		if not isOpen(page) or req ~= page.HealthReq then
			return
		end
		if err or not checks then
			local why = if err then err.message or err.code else "no answer"
			page.Health:Set({ { Level = "error", Text = "the check did not run: " .. why } })
		else
			page.Health:Set(checks)
		end
	end)
end

-- The plugin was installed or updated: describe and check what is there now.
local function refresh(page: Page)
	-- An installed page describes the version now installed.
	local p = installedInfo(Plugins.All:Get(), page.Name)
	if page.Version and p and not p.Dev then
		page.Version = p.Version
	end
	follow(page)
	loadDetail(page)
	-- An install or update changes what the checks see.
	check(page)
end

local function jobEnded(name: string)
	for _, page in pages do
		if page.Name == name then
			refresh(page)
		end
	end
end

-- Settings ---------------------------------------------------------------

local function closeEdit(page: Page)
	local edit = page.Edit:Get()
	if edit then
		page.Edit:Set(nil)
		edit.Scope:Destroy()
	end
end

-- The choices of a list of enum items; nil for any other field.
local function pickChoices(f: SettingField): { SettingChoice }?
	if f.Type == "list" and f.Item and f.Item.Type == "enum" then
		return f.Item.Choices or {}
	end
	return nil
end

-- What f holds in the form, comparable with ==: a list of enum items
-- gives its picked values in choice order, one per line.
local function current(edit: SettingsEdit, f: SettingField): any
	local picks = edit.Picks[f.Key]
	if picks then
		local on = {}
		for _, c in pickChoices(f) or {} do
			local pick = picks[c.Value]
			if pick and pick:Get() then
				table.insert(on, c.Value)
			end
		end
		return table.concat(on, "\n")
	end
	local value = edit.Values[f.Key]
	return if value then value:Get() else nil
end

local function setCurrent(edit: SettingsEdit, f: SettingField, v: any)
	local picks = edit.Picks[f.Key]
	if picks then
		local on = {}
		for item in string.gmatch(v, "[^\n]+") do
			on[item] = true
		end
		for value, pick in picks do
			pick:Set(on[value] == true)
		end
	elseif edit.Values[f.Key] then
		edit.Values[f.Key]:Set(v)
	end
end

-- Open the form on form's values; err says why it opened again. from is
-- the form it replaces: its changes carry over where form left the
-- value as it was, and the titles of those form overrode come back.
local function openEdit(page: Page, form: SettingsForm, err: string?, from: SettingsEdit?): { string }
	local scope = page.Scope:Inner()
	local values: { [string]: Value<any> } = {}
	local picks: { [string]: { [string]: Value<boolean> } } = {}
	local start: { [string]: any } = {}
	local unset: { [string]: boolean } = {}
	for _, f in form.Fields do
		if f.Type ~= "secret" then
			local v: any = f.Value
			if v == nil then
				v = f.Default
			end
			local choices = pickChoices(f)
			if choices then
				local on = {}
				for _, item in if type(v) == "table" then v else {} do
					on[tostring(item)] = true
				end
				local list = {}
				picks[f.Key] = {}
				for _, c in choices do
					picks[f.Key][c.Value] = scope:Value(on[c.Value] == true)
					if on[c.Value] then
						table.insert(list, c.Value)
					end
				end
				start[f.Key] = table.concat(list, "\n")
			else
				local canUnset = f.Default == nil and (f.Optional or f.Value == nil)
				if f.Type == "bool" then
					v = v == true
				elseif (f.Type == "int" or f.Type == "float" or f.Type == "enum") and canUnset then
					unset[f.Key] = true
					v = if v == nil then "" else tostring(v)
				elseif f.Type == "int" or f.Type == "float" then
					v = tonumber(v) or 0
				elseif f.Type == "list" then
					-- Items sit between commas, so an item that holds one
					-- cannot round-trip: the form shows that list read-only.
					local comma = false
					for _, item in if type(v) == "table" then v else {} do
						if string.find(tostring(item), ",", 1, true) then
							comma = true
							break
						end
					end
					if comma then
						v = nil
					elseif v == nil then
						v = ""
					else
						v = Detail.value({ Type = "list", Value = v } :: any)
						v = if v == "—" then "" else v
					end
				elseif f.Type == "enum" and v == nil then
					local first = f.Choices and f.Choices[1]
					v = if first then first.Value else ""
				else
					v = if v == nil then "" else tostring(v)
				end
				if v ~= nil or f.Type ~= "list" then
					values[f.Key] = scope:Value(v)
					start[f.Key] = v
				end
			end
		end
	end
	local edit: SettingsEdit = {
		Scope = scope,
		Rev = form.Rev,
		Fields = form.Fields,
		Values = values,
		Picks = picks,
		Start = start,
		Unset = unset,
		Error = scope:Value(err),
		ShowAdvanced = scope:Value(if from then from.ShowAdvanced:Get() else false),
	}
	local overridden: { string } = {}
	if from then
		for _, f in from.Fields do
			local now = current(from, f)
			if now ~= nil and now ~= from.Start[f.Key] and start[f.Key] ~= nil then
				if start[f.Key] == from.Start[f.Key] then
					setCurrent(edit, f, now)
				else
					table.insert(overridden, f.Title)
				end
			end
		end
	end
	closeEdit(page)
	page.Edit:Set(edit)
	return overridden
end

local function editSettings(page: Page)
	local live = page.Live:Get()
	if not live then
		note:Set(page.Name .. " is not installed")
		return
	end
	local settings = live.Settings
	if not settings then
		note:Set("Settings here are " .. Served.UNAVAILABLE .. "; config.toml [plugins." .. page.Name .. "] holds them")
		return
	end
	local form = settings:Get()
	if #form.Fields == 0 then
		note:Set(page.Name .. " has no settings")
		return
	end
	page.Rebind:Set(nil)
	openEdit(page, form)
end

local function saveSettings(page: Page)
	local edit = page.Edit:Get()
	local live = page.Live:Get()
	if not edit or not live then
		return
	end
	local values: { [string]: any } = {}
	local changed = false
	for _, f in edit.Fields do
		local now = current(edit, f)
		if now ~= nil and now ~= edit.Start[f.Key] then
			changed = true
			if edit.Picks[f.Key] then
				local items = {}
				for item in string.gmatch(now, "[^\n]+") do
					table.insert(items, item)
				end
				values[f.Key] = h7:Array(items)
			elseif f.Type == "list" then
				local items, bad = Detail.items(now, if f.Item then f.Item.Type else "string")
				if bad then
					edit.Error:Set(f.Title .. ": " .. bad)
					return
				end
				values[f.Key] = h7:Array(items)
			elseif now == "" and f.Optional then
				values[f.Key] = h7.null
			elseif edit.Unset[f.Key] and (f.Type == "int" or f.Type == "float") then
				local n = tonumber(now)
				if n == nil or (f.Type == "int" and n ~= math.floor(n)) then
					local what = if f.Type == "int" then "a whole number" else "a number"
					edit.Error:Set(f.Title .. ": \"" .. tostring(now) .. "\" is not " .. what)
					return
				end
				values[f.Key] = n
			elseif f.Type == "int" then
				values[f.Key] = math.floor(now)
			else
				values[f.Key] = now
			end
		end
	end
	if not changed then
		closeEdit(page)
		note:Set("No setting changed")
		return
	end
	local name = page.Name
	local settings = live.Settings
	if not settings then
		return
	end
	Served.after(function()
		return Plugins:SaveSettings(name, values :: JsonObject, edit.Rev)
	end, function(ok: boolean?, err: H7Error?)
		if page.Edit:Get() ~= edit then
			return
		end
		if ok then
			closeEdit(page)
			note:Set(name .. " settings saved")
		elseif err and err.code == "h7/stale_form" then
			local function reopen(form: SettingsForm)
				local overridden = openEdit(page, form, nil, edit)
				local now = page.Edit:Get()
				if now then
					now.Error:Set(Detail.stale(overridden))
				end
			end
			local form = settings:Get()
			if form.Rev ~= edit.Rev then
				reopen(form)
				return
			end
			-- The live form has not caught up with config.toml yet.
			edit.Error:Set("config.toml changed while you edited; reading it again…")
			edit.Scope:Cleanup(settings.Changed:Connect(function(newer: SettingsForm)
				if newer.Rev ~= edit.Rev and page.Edit:Get() == edit then
					reopen(newer)
				end
			end))
		else
			edit.Error:Set(if err then err.message or err.code else "not saved")
		end
	end)
end

-- The form's nodes for one field.
local function fieldNodes(edit: SettingsEdit, f: SettingField, into: { Node })
	local value = edit.Values[f.Key]
	local picks = edit.Picks[f.Key]
	if f.Type == "secret" then
		table.insert(into, UI.Text({ Text = f.Title .. "  set it with H7's secret prompt", Color = "t3" }))
	elseif picks then
		table.insert(into, UI.Text({ Text = f.Title .. (if f.Help then "  " .. f.Help else "") }))
		for _, c in pickChoices(f) or {} do
			table.insert(into, UI.Toggle({ Label = f.Title .. ": " .. c.Label, Value = picks[c.Value] }))
		end
	elseif f.Type == "bool" then
		table.insert(into, UI.Toggle({ Label = f.Title, Help = f.Help, Value = value }))
	elseif (f.Type == "int" or f.Type == "float") and edit.Unset[f.Key] then
		table.insert(into, UI.TextField({ Label = f.Title, Help = f.Help or "empty: not set", Value = value }))
	elseif f.Type == "int" or f.Type == "float" then
		table.insert(
			into,
			UI.NumberField({
				Label = f.Title,
				Help = f.Help,
				Value = value,
				Min = f.Min,
				Max = f.Max,
				Step = if f.Type == "int" then 1 else nil,
			})
		)
	elseif f.Type == "enum" then
		local options = f.Choices or {}
		if edit.Unset[f.Key] then
			options = table.clone(options)
			table.insert(options, 1, { Value = "", Label = "(not set)" })
		end
		table.insert(into, UI.Select({ Label = f.Title, Help = f.Help, Value = value, Options = options }))
	elseif f.Type == "list" and not value then
		local text = Detail.value(f) .. "  an item holds a comma; change it in config.toml"
		table.insert(into, UI.Text({ Text = f.Title .. "  " .. text, Color = "t3" }))
	else
		local help = if f.Type == "list" then "items between commas" else f.Help
		table.insert(into, UI.TextField({ Label = f.Title, Help = help, Value = value }))
	end
end

-- The fields that are (or are not) advanced: those with no group first,
-- then each group under its heading, groups in the order they first come.
local function grouped(edit: SettingsEdit, advanced: boolean, into: { Node })
	local order: { string } = {}
	local byGroup: { [string]: { SettingField } } = {}
	for _, f in edit.Fields do
		if f.Advanced == advanced then
			local g = f.Group or ""
			if not byGroup[g] then
				byGroup[g] = {}
				if g ~= "" then
					table.insert(order, g)
				end
			end
			table.insert(byGroup[g], f)
		end
	end
	for _, f in byGroup[""] or {} do
		fieldNodes(edit, f, into)
	end
	for _, g in order do
		table.insert(into, UI.Text({ Text = g, Bold = true }))
		for _, f in byGroup[g] do
			fieldNodes(edit, f, into)
		end
	end
end

local function settingsForm(use: Use, edit: SettingsEdit, page: Page): Node
	local fields: { Node } = {}
	grouped(edit, false, fields)
	local anyAdvanced = false
	for _, f in edit.Fields do
		anyAdvanced = anyAdvanced or f.Advanced
	end
	if anyAdvanced then
		table.insert(fields, UI.Toggle({ Label = "Show advanced settings", Value = edit.ShowAdvanced }))
		if use(edit.ShowAdvanced) then
			grouped(edit, true, fields)
		end
	end
	local children: { Node } = {
		UI.Text({ Text = "Settings  ctrl+s saves, esc cancels", Bold = true }),
		UI.Form({
			Fields = fields,
			SubmitLabel = "save",
			OnSubmit = function()
				saveSettings(page)
			end,
			OnCancel = function()
				closeEdit(page)
			end,
		}),
	}
	local err = use(edit.Error)
	if err then
		table.insert(children, UI.Text({ Text = err, Color = "err" }))
	end
	return UI.Column({ Children = children })
end

-- Keys -----------------------------------------------------------------

local function selected<T>(list: { T }, id: string?, idOf: (T) -> string): T?
	for _, item in list do
		if idOf(item) == id then
			return item
		end
	end
	return list[1]
end

local function rebindTo(page: Page)
	local b = page.Rebind:Get()
	if not b then
		return
	end
	local kind, words = Detail.keys(page.RebindText:Get())
	page.Rebind:Set(nil)
	if kind == "empty" then
		return
	end
	local keys: { string }? = if kind == "default" then nil elseif kind == "none" then {} else words
	Served.after(function()
		return Plugins:Rebind(b.Action, keys)
	end, function(ok: boolean?, err: H7Error?)
		if ok then
			local said = if kind == "default"
				then "back to its own keys"
				elseif kind == "none" then "unbound"
				else "bound to " .. table.concat(words, " ")
			note:Set(b.Desc .. " " .. said)
		elseif err and err.code == "h7/key_reserved" then
			note:Set("H7 keeps that key for itself: " .. (err.message or err.code))
		else
			note:Set(b.Desc .. " not rebound: " .. (if err then err.message or err.code else "it failed"))
		end
	end)
end

local function startRebind(page: Page)
	local live = page.Live:Get()
	if not live then
		return
	end
	local keys = live.Keys
	if not keys then
		note:Set("Rebinding keys here is " .. Served.UNAVAILABLE)
		return
	end
	local b = selected(keys:Get(), page.KeySel:Get(), function(x: Binding): string
		return x.Action
	end)
	if not b then
		note:Set(page.Name .. " has no keys")
		return
	end
	closeEdit(page)
	page.RebindText:Set("")
	page.Rebind:Set(b)
end

local KEY_COLUMNS: { Column } = {
	{ Key = "keys", Title = "keys", Min = 6, Max = 24 },
	{ Key = "desc", Title = "action", Min = 10, Max = 30 },
	{ Key = "note", Title = "conflicts", Min = 10, Flex = true, Drop = 1 },
}

local function keysPane(use: Use, page: Page, live: Live): Node
	local b = use(page.Rebind)
	if b then
		return UI.Column({
			Children = {
				UI.Text({ Text = "Keys  ctrl+s saves, esc cancels", Bold = true }),
				UI.Form({
					Fields = {
						UI.TextField({
							Label = "keys for " .. b.Desc,
							Value = page.RebindText,
							Placeholder = if #b.Keys > 0 then table.concat(b.Keys, " ") else "none",
							Help = "keys between spaces; none unbinds; default goes back to the plugin's own",
						}),
					},
					SubmitLabel = "rebind",
					OnSubmit = function()
						rebindTo(page)
					end,
					OnCancel = function()
						page.Rebind:Set(nil)
					end,
				}),
			},
		})
	end
	local keys = live.Keys
	if not keys then
		return UI.Column({
			Children = {
				UI.Text({ Text = "Keys", Bold = true }),
				UI.Text({ Text = "  " .. Served.UNAVAILABLE, Color = "t3" }),
			},
		})
	end
	local active = use(page.Pane) == "keys"
	local rows: { TableRow } = {}
	for _, binding in use(keys) do
		table.insert(rows, {
			Id = binding.Action,
			Cells = {
				keys = if #binding.Keys > 0 then table.concat(binding.Keys, " ") else "none",
				desc = binding.Desc,
				note = UI.Text({
					Text = if #binding.Conflicts > 0
						then "conflicts with " .. table.concat(binding.Conflicts, ", ")
						else "",
					Color = "warn",
				}),
			},
		})
	end
	return UI.Column({
		Children = {
			UI.Text({ Text = "Keys  enter to rebind", Bold = active }),
			-- Only the active pane's table has a selection, so the arrows
			-- move in the pane tab picked.
			UI.Table({
				Columns = KEY_COLUMNS,
				Rows = rows,
				Selected = if active then page.KeySel else nil,
				Empty = "  (none)",
			}),
		},
	})
end

-- Panes ----------------------------------------------------------------

local function heading(text: string): Node
	return UI.Text({ Text = text, Bold = true })
end

local function line(text: string, color: Token?): Node
	return UI.Text({ Text = "  " .. text, Color = color })
end

local function leftPane(use: Use, page: Page, live: Live?): Node
	local out: { Node } = {}
	local d = use(page.Detail)
	if d and d.Notes then
		table.insert(out, heading("What's new"))
		table.insert(out, UI.Markdown({ Text = d.Notes }))
	end
	table.insert(out, heading("README"))
	local err = use(page.Error)
	if err == Served.UNAVAILABLE then
		table.insert(
			out,
			UI.Text({ Text = "The README and permissions are " .. Served.UNAVAILABLE .. ".", Color = "t3" })
		)
	elseif err then
		table.insert(out, UI.Text({ Text = "The details could not be read: " .. err .. ".", Color = "err" }))
	elseif not d then
		table.insert(out, UI.Text({ Text = "Reading…", Color = "t3" }))
	elseif d.Readme then
		table.insert(out, UI.Markdown({ Text = d.Readme }))
	else
		table.insert(out, UI.Text({ Text = "No README.", Color = "t3" }))
	end
	for _, capture in if d then d.Captures else {} do
		table.insert(out, UI.Text({ Text = "screenshot assets/" .. capture.Name, Color = "t3" }))
		table.insert(out, UI.Code({ Text = capture.Text }))
	end
	if live then
		local edit = use(page.Edit)
		if edit then
			table.insert(out, settingsForm(use, edit, page))
		else
			local settings = live.Settings
			if settings then
				table.insert(out, heading("Settings  s to change"))
				local fields = use(settings).Fields
				for _, f in fields do
					table.insert(out, line(f.Title .. "  " .. Detail.value(f)))
				end
				if #fields == 0 then
					table.insert(out, line("(none)", "t3"))
				end
			else
				table.insert(out, heading("Settings"))
				table.insert(
					out,
					line(Served.UNAVAILABLE .. "; config.toml [plugins." .. page.Name .. "] holds them", "t3")
				)
			end
		end
		table.insert(out, keysPane(use, page, live))
	end
	return UI.Column({ Grow = 1, Children = out })
end

local GRANT_COLUMNS: { Column } = {
	{ Key = "tool", Title = "tool", Min = 6, Max = 20 },
	{ Key = "rule", Title = "rule", Min = 10, Flex = true },
}

local function rightPane(use: Use, page: Page, live: Live?, p: PluginInfo?): Node
	local out: { Node } = { heading("Permissions") }
	local d = use(page.Detail)
	for _, perm in if d then d.Permissions else {} do
		table.insert(out, line(Detail.label(perm) .. "  " .. perm.Text))
	end
	if d and #d.Permissions == 0 then
		table.insert(out, line("(none)", "t3"))
	end
	local since = d and d.Previous and Detail.diff("since " .. d.Previous, d.PreviousDiff)
	if since then
		table.insert(out, line(since, "t2"))
	end
	local coming = d and Detail.diff("in " .. d.Version, d.PermissionDiff)
	if d and coming then
		local asks = if Detail.asks(d.PermissionDiff) then "  new permissions: H7 asks before it updates" else ""
		table.insert(out, line(coming .. asks, "warn"))
	end
	if not live or not p then
		table.insert(out, UI.Text({ Text = "Not installed. i installs it.", Color = "t2" }))
		return UI.Column({ Grow = 1, Children = out })
	end
	local grants = if live.Grants then use(live.Grants) else {}
	if #grants > 0 then
		local rows: { TableRow } = {}
		for _, g in grants do
			table.insert(rows, { Id = g.Rule, Cells = { tool = g.Tool, rule = g.Rule } })
		end
		local active = use(page.Pane) == "grants"
		table.insert(out, UI.Text({ Text = "Allowed without asking  x to revoke", Bold = active }))
		table.insert(
			out,
			UI.Table({ Columns = GRANT_COLUMNS, Rows = rows, Selected = if active then page.GrantSel else nil })
		)
	end
	table.insert(out, heading("Health  c to re-run"))
	local checks = use(page.Health)
	local cost = if costs then use(costs)[page.Name] else nil
	for _, l in Detail.health(p, checks, cost) do
		table.insert(out, line(if l.Glyph == "" then l.Text else l.Glyph .. " " .. l.Text, l.Color))
	end
	if not checks then
		table.insert(out, line("checking…", "t3"))
	end
	local full = use(page.FullLog)
	table.insert(out, heading(if full then "Log  l for the last 5" else "Log (last 5)  l for all"))
	local entries = use(if full then live.All else live.Last)
	for _, e in entries do
		local text = if e.Level == "info" then e.Text else e.Level .. ": " .. e.Text
		local color: Token = if e.Level == "error" then "err" elseif e.Level == "warn" then "warn" else "t2"
		table.insert(
			out,
			UI.Row({
				Gap = 1,
				Children = {
					UI.Text({ Text = " " }),
					UI.Time({ AtMs = e.AtMs, Format = "clock", Color = "t3" }),
					UI.Text({ Text = text, Color = color }),
				},
			})
		)
	end
	if #entries == 0 then
		table.insert(out, line("(nothing yet)", "t3"))
	end
	return UI.Column({ Grow = 1, Children = out })
end

local function renderPage(use: Use, page: Page): Node
	local p = installedInfo(use(Plugins.All), page.Name)
	local e = entryOf(use(registry), page.Name)
	local d = use(page.Detail)
	local live = if p then use(page.Live) else nil
	local version = if d
			and d.Installed
			and d.Version ~= d.Installed
		then d.Installed .. " → " .. d.Version
		elseif p then (if p.Dev then "dev" else p.Version)
		elseif d then d.Version
		elseif e then e.Version
		else "?"
	local tier = if p then (if p.Dev then "unverified" else p.Tier) elseif e then e.Tier else nil
	local title = "h7 plugins › " .. page.Name .. " " .. version
	if tier then
		title ..= "  " .. Rows.tier(tier)
	end
	local children: { Node } = {
		UI.Text({ Text = title, Bold = true }),
		UI.Row({ Gap = 3, Children = { leftPane(use, page, live), rightPane(use, page, live, p) } }),
	}
	for _, l in band(use) do
		table.insert(children, l)
	end
	local said = use(note)
	if said then
		table.insert(children, UI.Text({ Text = said, Color = "t2" }))
	end
	local footer = if p
		then "s settings  u update  d on/off  r reload  c check  l log  tab next pane  esc back"
		else "i install  esc back"
	table.insert(children, UI.Text({ Text = footer, Color = "t3" }))
	return UI.Column({ Children = children })
end

-- Open name's page in win. version: the one to describe (the installed
-- one from Installed), nil for the registry's newest.
local function openPage(win: Window, name: string, version: string?, opts: PageOpts?)
	local old = pages[win.Id]
	if old then
		pages[win.Id] = nil
		old.Scope:Destroy()
	end
	local scope = h7.Root:Inner()
	local page: Page = {
		Scope = scope,
		Name = name,
		Win = win,
		Version = version,
		Detail = scope:Value(nil :: PluginDetail?),
		Error = scope:Value(nil :: string?),
		Health = scope:Value(nil :: { HealthCheck }?),
		FullLog = scope:Value(opts ~= nil and opts.Log == true),
		Pane = scope:Value("keys"),
		KeySel = scope:Value(nil :: string?),
		GrantSel = scope:Value(nil :: string?),
		Edit = scope:Value(nil :: SettingsEdit?),
		Rebind = scope:Value(nil :: Binding?),
		RebindText = scope:Value(""),
		Live = scope:Value(nil :: Live?),
		Confirm = nil,
		Seen = devState(installedInfo(Plugins.All:Get(), name)),
		LogSeq = 0,
		DetailReq = 0,
		HealthReq = 0,
	}
	pages[win.Id] = page
	if not costs then
		costs = Plugins:Costs()
	end
	note:Set(nil)
	follow(page)
	loadDetail(page)
	check(page)
	-- The list can catch up after the job ends, or another client can
	-- install or update the plugin: once it shows up, or lists another
	-- version than the page describes, describe it again. When the list
	-- is first, the job's end checks once more; that costs one more check.
	scope:Cleanup(Plugins.All.Changed:Connect(function(list: { PluginInfo })
		local p = installedInfo(list, name)
		if not p then
			return
		end
		local moved = page.Version ~= nil and not p.Dev and p.Version ~= page.Version
		-- A dev plugin reloads when its folder is saved: core checks the
		-- folder again, so show its checks (file:line errors) again.
		local seen = devState(p)
		local reloaded = seen ~= nil and seen ~= page.Seen
		page.Seen = seen
		if moved or reloaded or not page.Live:Get() then
			refresh(page)
		end
	end))
	pageScreen:Open(win)
	if opts and opts.Settings then
		editSettings(page)
	end
end

local function revoke(page: Page)
	local live = page.Live:Get()
	if not live or page.Pane:Get() ~= "grants" then
		return
	end
	local g = selected(
		if live.Grants then live.Grants:Get() else {},
		page.GrantSel:Get(),
		function(x: InstallGrant): string
			return x.Rule
		end
	)
	if not g then
		return
	end
	if page.Confirm ~= g.Rule then
		page.Confirm = g.Rule
		note:Set("x again revokes " .. g.Tool)
		return
	end
	page.Confirm = nil
	local tool = g.Tool
	Served.after(function()
		return Plugins:Revoke(page.Name, g.Rule)
	end, function(ok: boolean?, err: H7Error?)
		if ok then
			note:Set(tool .. " revoked: H7 asks before it runs again")
		else
			note:Set(tool .. " not revoked: " .. (if err then err.message or err.code else "it failed"))
		end
	end)
end

type Key = { Desc: string, Run: (win: Window) -> () }

-- A page key. Every one but x (keep) forgets a pending revoke.
local function pageKey(desc: string, run: (page: Page) -> (), keep: boolean?): Key
	return {
		Desc = desc,
		Run = function(win: Window)
			local page = pages[win.Id]
			if not page then
				return
			end
			if not keep and page.Confirm then
				page.Confirm = nil
				note:Set(nil)
			end
			run(page)
		end,
	}
end

local function back(page: Page)
	if page.Edit:Get() then
		closeEdit(page)
	elseif page.Rebind:Get() then
		page.Rebind:Set(nil)
	else
		pageScreen:Close(page.Win)
	end
end

local function withInfo(page: Page, fn: (p: PluginInfo) -> ())
	local p = installedInfo(Plugins.All:Get(), page.Name)
	if p then
		fn(p)
	end
end

--- Make the page's screen. Call once, at load.
function M.setup(ctx: Ctx)
	actions = ctx
	note = ctx.Note
	registry = ctx.Registry
	band = ctx.Band
	pageScreen = UI:Screen({
		Id = "plugin",
		Keys = {
			esc = pageKey("back", back),
			q = pageKey("back", back),
			s = pageKey("settings", editSettings),
			u = pageKey("update", function(page: Page)
				withInfo(page, function(p: PluginInfo)
					actions.Update(p.Name)
				end)
			end),
			d = pageKey("turn on or off", function(page: Page)
				withInfo(page, actions.Toggle)
			end),
			r = pageKey("reload", function(page: Page)
				withInfo(page, function(p: PluginInfo)
					actions.Reload(p.Name)
				end)
			end),
			c = pageKey("run the checks", check),
			l = pageKey("all the log, or the last 5 lines", function(page: Page)
				page.FullLog:Set(not page.FullLog:Get())
			end),
			i = pageKey("install", function(page: Page)
				if installedInfo(Plugins.All:Get(), page.Name) then
					note:Set(page.Name .. " is installed")
					return
				end
				local e = entryOf(registry:Get(), page.Name)
				if e then
					actions.Install(e)
				end
			end),
			tab = pageKey("next pane", function(page: Page)
				local pane = if page.Pane:Get() == "keys" then "grants" else "keys"
				-- Start on the row the table marks (the first when none is
				-- picked, or the picked one is gone), so the first arrow
				-- moves from there.
				local live = page.Live:Get()
				if live and pane == "keys" then
					local b = selected(
						if live.Keys then live.Keys:Get() else {},
						page.KeySel:Get(),
						function(x: Binding): string
							return x.Action
						end
					)
					if b then
						page.KeySel:Set(b.Action)
					end
				elseif live then
					local g = selected(
						if live.Grants then live.Grants:Get() else {},
						page.GrantSel:Get(),
						function(x: InstallGrant): string
							return x.Rule
						end
					)
					if g then
						page.GrantSel:Set(g.Rule)
					end
				end
				page.Pane:Set(pane)
			end),
			enter = pageKey("rebind", function(page: Page)
				if page.Pane:Get() == "keys" and not page.Edit:Get() and not page.Rebind:Get() then
					startRebind(page)
				end
			end),
			x = pageKey("revoke a grant (press twice)", revoke, true),
		},
		Render = function(scope: Scope, win: Window): Rendered
			return scope:Computed(function(use: Use): Node
				local page = pages[win.Id]
				if not page then
					return UI.Text({ Text = "" })
				end
				return renderPage(use, page)
			end)
		end,
	})

	pageScreen.Closed:Connect(function(win: Window)
		local page = pages[win.Id]
		if page then
			pages[win.Id] = nil
			page.Scope:Destroy()
		end
	end)
end

M.open = openPage
M.jobEnded = jobEnded

--- Close the page in win, if it is open.
function M.close(win: Window)
	pageScreen:Close(win)
end

return M
