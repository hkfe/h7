--!strict
-- git: each thread's branch in the status line,
--
--   feature/login ●3 ↑2
--
-- one status segment per thread, targeted at it, so a window shows the
-- branch of the thread it shows. One task reads everything: it learns each
-- thread's folder from its first log entry (thread.created), then asks Git
-- for each folder's status every 2 s and redraws what changed.

local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")
local Settings = h7:GetService("Settings")
local Git = h7:GetService("Git")
local Threads = h7:GetService("Threads")

local Json = require("./json")
local Segment = require("./segment")

local EVERY_MS = 2000
-- A plugin holds at most 64 mounts: the newest threads get a segment.
local MAX_SEGMENTS = 48

local counts = Settings:Bool("show_counts")
local aheadBehind = Settings:Bool("show_ahead_behind")

-- thread address -> its folder, once read ("" when it has none).
local folderOf: { [string]: string } = {}
-- Threads whose folder is still to read, oldest first.
local toLearn: { string } = {}
local learning: { [string]: boolean } = {}
-- folder -> its last status (false outside a repository or unreadable).
local statusOf: { [string]: Segment.Status | false } = {}
-- thread -> the text its segment shows now.
local shown: { [string]: string } = {}
local shownCount = 0

local function options(): Segment.Options
	return { Counts = counts:Get(), AheadBehind = aheadBehind:Get() }
end

local function hide(thread: string)
	if shown[thread] then
		UI:Unmount(Segment.id(thread))
		shown[thread] = nil
		shownCount -= 1
	end
end

local function draw(thread: string)
	local folder = folderOf[thread]
	local status = if folder and folder ~= "" then statusOf[folder] else nil
	local parts = Segment.parts(if status then status else nil, options())
	if #parts == 0 then
		hide(thread)
		return
	end
	local words = {}
	for _, p in parts do
		table.insert(words, p.Tone .. ":" .. p.Text)
	end
	local key = table.concat(words, " ")
	if shown[thread] == key then
		return
	end
	if not shown[thread] then
		if shownCount >= MAX_SEGMENTS then
			return
		end
		shownCount += 1
	end
	shown[thread] = key
	UI:Mount({
		Id = Segment.id(thread),
		Slot = "status",
		Target = thread,
		Order = 100,
		Render = function()
			local children = {}
			for _, p in parts do
				table.insert(children, UI.Text({ Text = p.Text, Tone = p.Tone }))
			end
			return UI.Row({ Children = children })
		end,
	})
end

local function drawAll()
	for thread in folderOf do
		draw(thread)
	end
end

local function want(thread: string)
	-- A subagent's own log: its parent thread speaks for it.
	if string.find(thread, "/agent/", 1, true) then
		return
	end
	if folderOf[thread] or learning[thread] then
		return
	end
	learning[thread] = true
	table.insert(toLearn, thread)
end

local function forget(thread: string)
	hide(thread)
	folderOf[thread] = nil
	learning[thread] = nil
end

-- The folder a thread was created in, from its first log entry.
local function learn(thread: string)
	local stream = Threads:Transcript(thread, 0, nil, 1)
	local entry, err = stream:Next()
	learning[thread] = nil
	if err then
		print("threads.transcript " .. thread .. ": " .. err.message)
		return
	end
	local cwd = ""
	if entry and entry.Kind == "thread.created" and entry.Json ~= "" then
		local data = Json.decode(entry.Json)
		if type(data) == "table" then
			local created = if type(data.created) == "table" then data.created else data
			if type(created.cwd) == "string" then
				cwd = created.cwd
			end
		end
	end
	folderOf[thread] = cwd
	if cwd ~= "" and statusOf[cwd] == nil then
		statusOf[cwd] = false
	end
end

local function same(a: Segment.Status | false | nil, b: Segment.Status | false | nil): boolean
	if not a or not b then
		return a == b
	end
	return a.Branch == b.Branch
		and a.Detached == b.Detached
		and a.Ahead == b.Ahead
		and a.Behind == b.Behind
		and a.Staged == b.Staged
		and a.Unstaged == b.Unstaged
		and a.Untracked == b.Untracked
		and a.Conflicted == b.Conflicted
end

-- folder -> the error it last gave, so the log has it once.
local failedWith: { [string]: string } = {}

local function readFolder(folder: string)
	local status, err = Git:Status(folder):Await()
	if err then
		if failedWith[folder] ~= err.code then
			failedWith[folder] = err.code
			print("git.status " .. folder .. ": " .. err.message)
		end
		status = nil
	else
		failedWith[folder] = nil
	end
	local now: Segment.Status | false = if status then status :: any else false
	if same(statusOf[folder], now) then
		return
	end
	statusOf[folder] = now
	for thread, f in folderOf do
		if f == folder then
			draw(thread)
		end
	end
end

Tasks:Spawn(function()
	local list, err = Threads:List(nil, 0):Await()
	if err then
		print("threads.list: " .. err.message)
	else
		for _, info in list or {} do
			want(info.Address)
		end
	end
	while true do
		while #toLearn > 0 do
			local thread = table.remove(toLearn, 1) :: string
			if learning[thread] then
				learn(thread)
			end
		end
		local folders = {}
		for folder in statusOf do
			table.insert(folders, folder)
		end
		for _, folder in folders do
			readFolder(folder)
		end
		Tasks:Sleep(EVERY_MS):Await()
	end
end)

Threads.Appended:Connect(function(thread: string, _seq: number, kind: string)
	if kind == "thread.created" then
		want(thread)
	elseif kind == "thread.closed" then
		forget(thread)
	end
end)

counts.Changed:Connect(drawAll)
aheadBehind.Changed:Connect(drawAll)
