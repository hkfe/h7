--!strict
-- thinking: a few words after each finished thinking block's line, so it
-- reads "thought for 7s about parsing argv". The words fade in.
--
-- summary = "visible" (default): the first words of the thinking text.
-- summary = "model": a few words from a small model (setting model), one
--   call at a time per thread; the visible words show meanwhile, and when
--   it has no answer.
-- summary = "off": nothing; the line keeps only the duration.
-- Redacted thinking has no text: its line keeps only the duration.

local Sessions = h7:GetService("Sessions")
local UI = h7:GetService("UI")
local Model = h7:GetService("Model")
local Settings = h7:GetService("Settings")
local Tasks = h7:GetService("Tasks")
local Words = require("./words")

local summary = Settings:String("summary")
local model = Settings:String("model")

-- The model's words by thinking block id, the newest KEEP kept. A row
-- binds to its value, so words that come later still show on it.
local KEEP = 500
local written: { [string]: Value<string?> } = {}
local order: { string } = {}

local function slot(id: string): Value<string?>
	local value = written[id]
	if value == nil then
		local made: Value<string?> = h7.Root:Value(nil :: string?)
		value = made
		written[id] = made
		table.insert(order, id)
		if #order > KEEP then
			written[table.remove(order, 1) :: string] = nil
		end
	end
	return value
end

-- Threads with a model call out: one at a time each, so a turn full of
-- thinking blocks does not start a call per block. A block that ends while
-- a call is out waits; a newer one replaces it, and the newest is asked
-- for when the call returns.
local asking: { [string]: boolean } = {}
local waiting: { [string]: ThinkingBlock } = {}

UI:Decorate({
	Id = "about",
	Rows = "thinking",
	Place = "label",
	Render = function(scope: Scope, row: ChatRow, _win: Window): Rendered
		local block = row.Thinking
		if block == nil or block.Text == "" then
			return nil
		end
		local text = block.Text
		local mine = slot(block.Id)
		return scope:Computed(function(use): Node?
			local mode = use(summary)
			if mode == "off" then
				return nil
			end
			local words = if mode == "model" then use(mine) or Words.visible(text) else Words.visible(text)
			if words == "" then
				return nil
			end
			return UI.Text({ Text = "about " .. words, Anim = "fade_in" })
		end)
	end,
})

Sessions.ThinkingFinished:Connect(function(session: Session, block: ThinkingBlock)
	if summary:Get() ~= "model" or block.Text == "" then
		return
	end
	if asking[session.Id] then
		waiting[session.Id] = block
		return
	end
	asking[session.Id] = true
	-- A handler cannot wait: the calls are awaited in a task.
	Tasks:Spawn(function()
		local current: ThinkingBlock? = block
		while current ~= nil and summary:Get() == "model" do
			local answer = Model:Complete({
				Model = model:Get(),
				Prompt = Words.prompt(current.Text),
				MaxTokens = 20,
			}):Await()
			local words = if answer then Words.fromModel(answer.Text) else ""
			if words ~= "" then
				slot(current.Id):Set(words)
			end
			current = waiting[session.Id]
			waiting[session.Id] = nil
		end
		waiting[session.Id] = nil
		asking[session.Id] = nil
	end)
end)
