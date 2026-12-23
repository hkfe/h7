local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Theme = h7:GetService("Theme")
local Settings = h7:GetService("Settings")
local Chat = h7:GetService("Chat")
local Sessions = h7:GetService("Sessions")
local Backends = h7:GetService("Backends")
local Workspace = h7:GetService("Workspace")
local Git = h7:GetService("Git")
local Exec = h7:GetService("Exec")
local Approvals = h7:GetService("Approvals")

local last = h7.Root:Value("none")
local picked = h7.Root:Value("nothing")
local greeting = Settings:String("greeting")
local narrowed = h7.Root:Value("none")
local resolved = h7.Root:Value("none")

-- A first narrower, replaced below: its stale handle's Remove must leave
-- the current one in place.
local first = Approvals:Narrow(function(_req)
	return { Verdict = "allow" }
end)

-- A push is denied; every other request asks. What it matched on shows
-- in the segment.
Approvals:Narrow(function(req)
	local subject = req.Tool.Subjects[1] or "?"
	narrowed:Set(subject)
	if string.sub(subject, 1, 8) == "git push" then
		return { Verdict = "deny", Reason = "no pushes" }
	end
	return { Verdict = "ask" }
end)
first:Remove()
Approvals.Resolved:Connect(function(_approval, outcome)
	resolved:Set(outcome)
end)

-- Sessions.All is live: a thread opened draws the segment again.
UI:Segment({
	Id = "state",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				local all = use(Sessions.All)
				return "threads "
					.. tostring(#all)
					.. " | "
					.. use(last)
					.. " | picked "
					.. use(picked)
					.. " | pending "
					.. tostring(#use(Approvals.Pending))
					.. " | narrowed "
					.. use(narrowed)
					.. " | resolved "
					.. use(resolved)
			end),
		})
	end,
})

Input:Command({
	Name = "wired",
	Description = "Name this chat and say what the services gave",
	Run = function(inv)
		local session = inv.Session
		if session == nil then
			last:Set("no session")
			return
		end
		UI:Toast(inv.Window, "wired ran")
		Chat:Rename(session, "named by wired")
		local chat = Chat:Of(session)
		local name = if chat then chat.Name else "no chat"
		local backend = Backends:Of(session)
		last:Set(greeting:Get() .. " ms " .. tostring(Theme:Ms(120)) .. " " .. tostring(name) .. " on " .. backend.Name)
	end,
})

local selected = h7.Root:Value(nil)
local picker = UI:Float({
	Id = "picker",
	Title = "Pick one",
	Render = function(_scope, _win, _props)
		return UI.List({
			Items = {
				{ Id = "a", Content = UI.Text({ Text = "Apple" }) },
				{ Id = "b", Content = "Banana" },
			},
			Selected = selected,
			OnActivate = function(id)
				picked:Set(id)
			end,
		})
	end,
})
picker.Closed:Connect(function(_win)
	last:Set("closed")
end)

Input:Command({
	Name = "pick",
	Description = "Pick a fruit in a float",
	Run = function(inv)
		picker:Open(inv.Window)
	end,
})

-- A float with a text field: enter puts what was typed in the segment.
local typed = h7.Root:Value("")
local namer
namer = UI:Float({
	Id = "namer",
	Title = "Name it",
	Keys = {
		enter = {
			Desc = "apply",
			Run = function(win)
				namer:Close(win)
				last:Set("typed " .. typed:Get())
			end,
		},
	},
	Render = function(_scope, _win, _props)
		return UI.TextField({ Label = "Name", Value = typed })
	end,
})

Input:Command({
	Name = "name",
	Description = "Type a name in a float",
	Run = function(inv)
		namer:Open(inv.Window)
	end,
})

-- Exec runs git off the plugin's thread, by default in the invoking
-- thread's folder (it finds fake-claude.jsonl there); Git and Workspace
-- answer for the thread's folder (no repository there).
Input:Command({
	Name = "tools",
	Description = "Run git through Exec and ask Git and Workspace",
	Run = function(inv)
		local folder = Workspace:Describe(inv.Session.Cwd)
		local threads = if folder then tostring(folder.Threads) else "none"
		local here = Exec:Run({ Program = "git", Args = { "hash-object", "fake-claude.jsonl" } })
		Exec:Run({ Program = "git", Args = { "--version" } }):Then(function(ran, err)
			local said = if ran then string.sub(ran.Stdout, 1, 11) else tostring(err and err.Code)
			here:Then(function(found)
				local where = if found and found.Code == 0 then "in thread" else "not in thread"
				Git:Status(inv.Session):Then(function(status, gerr)
					local repo = if gerr then tostring(gerr.Code) elseif status then "repo" else "no repo"
					last:Set(said .. " | " .. where .. " | " .. repo .. " | folder threads " .. threads)
				end)
			end)
		end)
	end,
})

Input:Command({
	Name = "fresh",
	Description = "Start a new chat in this thread's folder",
	Run = function(inv)
		inv.Window:NewChat()
	end,
})
