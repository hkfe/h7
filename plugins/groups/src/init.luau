--!strict
-- groups: threads grouped by repository (a worktree counts as its main
-- repository), by folder, or by tag. Other plugins read the groups through
-- this plugin's exports (src/exports.luau): the threads list shows a
-- heading per group when there are two or more.
--
--   /group                          how threads are grouped, and this thread's group and tags
--   /group by repo|folder|tag|none  kept across restarts; /group by default goes back to the setting
--   /tag <name>                     tag this thread's chat; /tag -<name> removes it

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Sessions = h7:GetService("Sessions")
local Workspace = h7:GetService("Workspace")
local Git = h7:GetService("Git")
local Storage = h7:GetService("Storage")
local Settings = h7:GetService("Settings")
local Plugins = h7:GetService("Plugins")

local Remote = require("./remote")

type Group = { Name: string, Chats: { string } }
type Tags = { list: { string } }

local MODES = { repo = true, folder = true, tag = true, none = true }
local MAX_TAGS = 8
local MAX_TAG = 32

local configured = Settings:String("by")
local saved = Storage:GetStore<<string>>("mode")
local tags = Storage:GetRecord<<Tags>>("tags")

-- What 0.4 kept, taken in once: v1's store held "by" and "tags/<chat>"
-- (a list of names). Storage hands it to the v1 store at version 0; each
-- value moves to the mode store or the tags record, unless the user set
-- one there already, and leaves the v1 store.
Storage:Migrate("v1", 0, function(old: any): any
	return old
end)
do
	local v1 = Storage:GetStore<<any>>("v1")
	for _, key in v1:Keys() do
		local value = v1:Get(key)
		local chat = string.match(key, "^tags/(.+)$")
		if key == "by" and type(value) == "string" and MODES[value] and saved:Get("by") == nil then
			saved:Set("by", value)
		elseif chat and type(value) == "table" then
			local list = {}
			for _, name in value do
				if type(name) == "string" and #list < MAX_TAGS then
					table.insert(list, name)
				end
			end
			if #list > 0 then
				tags:Update(chat, function(had: Tags?): Tags?
					return had or { list = list }
				end)
			end
		end
		v1:Remove(key)
	end
end

-- The mode /group by chose, over the setting.
local chosen = h7.Root:Value(nil :: string?)
do
	local by = saved:Get("by")
	if by and MODES[by] then
		chosen:Set(by)
	end
end
-- Bumped on each tag change, so the groups follow.
local tagged = h7.Root:Value(0)

local function by(use: Use?): string
	local get = use or function(v: any): any
		return v:Get()
	end
	local mode = get(chosen) or get(configured)
	return if MODES[mode] then mode else "repo"
end

local function folder(path: string): string
	return string.match(path, "([^/\\]+)[/\\]*$") or path
end

local function tagsOf(session: Session): { string }
	local found = tags:Get(session)
	return if found then table.clone(found.list) else {}
end

-- One Git watcher per folder, made once.
local watchers: { [string]: ReadValue<GitStatus?> } = {}
local function watch(path: string): ReadValue<GitStatus?>
	local w = watchers[path]
	if not w then
		w = Git:Watch(path)
		watchers[path] = w
	end
	return w
end

-- A thread's group: its key and label; nil when grouping is off.
local function groupOf(use: Use, session: Session, mode: string): (string?, string?)
	if mode == "none" then
		return nil, nil
	elseif mode == "tag" then
		local list = tagsOf(session)
		if #list == 0 then
			return "tag:", "untagged"
		end
		return "tag:" .. list[1], "#" .. list[1]
	end
	local cwd = session.Cwd
	local described = Workspace:Describe(cwd)
	if mode == "repo" and described and described.MainRoot then
		local main = described.MainRoot
		local status = use(watch(cwd))
		local label = if status and status.Remote then Remote.name(status.Remote) else nil
		local key = Workspace:Describe(main)
		return "repo:" .. (if key then key.Key else main), label or folder(main)
	end
	return "dir:" .. (if described then described.Key else cwd), folder(cwd)
end

-- Every group by label, in thread order. Two groups with one label: the
-- later one is labelled with its key.
local groups = h7.Root:Computed(function(use: Use): { [string]: Group }
	use(tagged)
	local mode = by(use)
	local out: { [string]: Group } = {}
	local owner: { [string]: string } = {}
	for _, session in use(Sessions.All) do
		local chat = use(session.ChatId)
		if chat and use(session.State) ~= "ended" then
			local key, label = groupOf(use, session, mode)
			if key and label then
				if owner[label] and owner[label] ~= key then
					label = string.gsub(key, "^%a+:", "")
				end
				owner[label] = key
				local group = out[label]
				if not group then
					group = { Name = label, Chats = {} }
					out[label] = group
				end
				table.insert(group.Chats, chat)
			end
		end
	end
	return out
end)

local function groupOfChat(chatId: string): Group?
	for _, group in groups:Get() do
		if table.find(group.Chats, chatId) then
			return group
		end
	end
	return nil
end

Plugins:Export({
	Groups = groups,
	GroupOf = groupOfChat,
})

local function say(inv: Invocation, text: string, level: Level?)
	UI:Toast(inv.Window, text, level)
end

Input:Command({
	Name = "group",
	Description = "How threads are grouped: /group by repo|folder|tag|none",
	Args = "[by repo|folder|tag|none|default]",
	Run = function(inv: Invocation)
		local word = string.match(inv.Args, "^by%s+(%a+)$")
		if word == "default" then
			saved:Remove("by")
			chosen:Set(nil)
			say(inv, "threads grouped by " .. by() .. " (config.toml)")
			return
		end
		if word then
			if not MODES[word] then
				say(inv, "group: by repo, folder, tag, none or default", "warn")
				return
			end
			if not saved:Set("by", word) then
				say(inv, "group: could not keep that (the plugin's store is full)", "warn")
				return
			end
			chosen:Set(word)
			say(inv, "threads grouped by " .. word)
			return
		end
		if inv.Args ~= "" then
			say(inv, "group: /group, or /group by repo|folder|tag|none", "warn")
			return
		end
		local text = "threads grouped by " .. by()
		local session = inv.Session
		if session then
			local chat = session.ChatId:Get()
			local group = if chat then groupOfChat(chat) else nil
			if group then
				text ..= "; this one: " .. group.Name
			end
			local list = tagsOf(session)
			if #list > 0 then
				text ..= "; tags: " .. table.concat(list, ", ")
			end
		end
		say(inv, text)
	end,
})

-- Keeps a chat's tags; false (and nothing changed) when the store refuses.
local function save(session: Session, list: { string }): boolean
	if #list == 0 then
		tags:Remove(session)
	elseif not tags:Set(session, { list = list }) then
		return false
	end
	tagged:Set(tagged:Get() + 1)
	return true
end

Input:Command({
	Name = "tag",
	Description = "Tag this chat: /tag <name>, /tag -<name> removes it",
	Args = "[name|-name]",
	Run = function(inv: Invocation)
		local session = inv.Session
		if not session or not session.ChatId:Get() then
			say(inv, "tag: a chat gets tags after its first message", "warn")
			return
		end
		local list = tagsOf(session)
		local word = string.match(inv.Args, "^(%S+)$")
		if not word then
			say(inv, if #list > 0 then "tags: " .. table.concat(list, ", ") else "no tags: /tag <name>")
			return
		end
		local remove = string.sub(word, 1, 1) == "-"
		local name = string.lower(if remove then string.sub(word, 2) else word)
		name = string.gsub(name, "^#", "")
		if not string.match(name, "^[%w_.-]+$") or #name > MAX_TAG then
			say(inv, "tag: letters, digits, _ . - only, at most " .. MAX_TAG, "warn")
			return
		end
		local at = table.find(list, name)
		if remove then
			if at then
				table.remove(list, at)
				if not save(session, list) then
					say(inv, "tag: could not keep that", "warn")
					return
				end
			end
			say(inv, "untagged " .. name)
			return
		end
		if not at then
			if #list >= MAX_TAGS then
				say(inv, "tag: at most " .. MAX_TAGS .. " tags", "warn")
				return
			end
			table.insert(list, name)
			table.sort(list)
			if not save(session, list) then
				say(inv, "tag: could not keep that (the plugin's store is full)", "warn")
				return
			end
		end
		say(inv, "tagged " .. name)
	end,
})
