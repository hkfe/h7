local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Fs = h7:GetService("Fs")
local Secrets = h7:GetService("Secrets")
local Net = h7:GetService("Net")
local Model = h7:GetService("Model")
local History = h7:GetService("History")

local said = h7.Root:Value("none")

UI:Segment({
	Id = "data",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "data " .. use(said)
			end),
		})
	end,
})

Input:Command({
	Name = "files",
	Run = function(_inv)
		local path = Fs:Join("$data", "notes.txt")
		local ok = Fs:Write(path, "hello")
		local back = Fs:Read(path)
		local names = {}
		for _, entry in Fs:List("$data") or {} do
			table.insert(names, entry.Name)
		end
		local outside, err = Fs:Write("$home/.claude/settings.json", "{}")
		said:Set(
			"files " .. tostring(ok) .. " " .. tostring(back) .. " " .. table.concat(names, ",")
				.. " outside " .. tostring(outside) .. " " .. tostring(err and err.code)
		)
	end,
})

Input:Command({
	Name = "fetch",
	Run = function(inv)
		local token = Secrets:Get("token")
		local redacted = Secrets:Redact("mail me at someone@example.com")
		Tasks:Spawn(function()
			local response, err = Net:Get(inv.Args, { Authorization = token:Format("Bearer {}") }):Await()
			if not response then
				said:Set("fetch failed " .. err.code)
				return
			end
			local json = response:Json()
			said:Set("fetch " .. response.Status .. " " .. tostring(json.ok) .. " " .. tostring(string.find(redacted, "someone", 1, true) == nil))
		end)
	end,
})

Input:Command({
	Name = "ask",
	Run = function(_inv)
		Tasks:Spawn(function()
			local answer, err = Model:Complete({ Prompt = "Name this thread" }):Await()
			if not answer then
				said:Set("ask failed " .. err.code .. " " .. err.message)
				return
			end
			local rows = History:PluginUsage():Await()
			local calls = 0
			for _, row in rows do
				if row.Plugin == "dataful" then
					calls += row.Calls
				end
			end
			said:Set("ask " .. answer.Text .. " calls " .. calls .. " models " .. tostring(#Model:List():Get() > 0))
		end)
	end,
})
