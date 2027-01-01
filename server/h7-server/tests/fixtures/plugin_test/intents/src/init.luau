local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Tasks = h7:GetService("Tasks")

local Said = h7.Root:Value("")
local Typed = h7.Root:Value("")
local Closed = h7.Root:Value(0)

local function closed()
	Closed:Set(Closed:Get() + 1)
end

-- Its return value is its reply.
Input:Command("hello", function(inv)
	return "hello " .. inv.Args
end)

-- Fails with its own code.
Input:Command("coded", function(inv)
	inv:Fail(h7:Error("not_ready", { what = inv.Args }))
end)

-- Replies later, from a task.
Input:Command("later", function(inv)
	Tasks:Spawn(function()
		Tasks:Sleep(1000):Await()
		inv:Reply({ Text = "done", Tone = "ok" })
	end)
end)

-- Opens its panel in the window that ran it.
Input:Command("box", function(inv)
	UI:SetPanel("box", {
		Title = "Box",
		Elements = {
			{ Id = "hello", Kind = "button", Label = "Hello", Command = "hello", Args = "button" },
		},
		OnClose = closed,
	})
	inv:Open("panel.box")
end)

-- A screen with an input and a button.
Input:Command("form", function(inv)
	UI:Mount({
		Id = "form",
		Slot = "screen",
		Title = "Form",
		OnClose = closed,
		Render = function()
			return UI.Stack({
				Children = {
					UI.Input({
						Value = Typed,
						OnSubmit = function(text)
							Said:Set("submitted " .. text)
						end,
					}),
					UI.Button({
						Text = "Note",
						OnPress = function()
							UI:Notify("pressed", { Group = "form" })
						end,
					}),
				},
			})
		end,
	})
	inv:Open("form")
end)

-- Asks the window that ran it; Said says how the ask ended.
Input:Command("ask", function(inv)
	local a = inv:Ask({
		Form = "pick",
		Question = "Which?",
		Choices = { { Id = "a", Label = "A" }, { Id = "b", Label = "B" } },
	})
	Said:Set(a.Outcome .. " " .. tostring(a.Value))
end)

-- Asks for any number of choices; Said says what came back.
Input:Command("multi", function(inv)
	local a = inv:Ask({
		Form = "multi",
		Question = "Which ones?",
		Choices = {
			{ Id = "a", Label = "A", Group = "first" },
			{ Id = "b", Label = "B", Keywords = { "bee" } },
		},
	})
	Said:Set(`{a.Outcome} {a.Ok} {table.concat(a.Values or {}, "+")} {a.Value}`)
end)

-- Asks for a branch name that must match its pattern.
Input:Command("branch", function(inv)
	local a = inv:Ask({
		Form = "text",
		Question = "Branch?",
		Pattern = "[a-z][a-z0-9-]*",
	})
	Said:Set(a.Outcome .. " " .. tostring(a.Value))
end)

-- 5,000 worktrees, too many to list in the ask: its Source pages them,
-- 100 at a time, keeping those whose name has the query.
local WORKTREES = {}
for n = 1, 5000 do
	WORKTREES[n] = `wt-{n}`
end

Input:Command("worktree", function(inv)
	local a = inv:Ask({
		Form = "pick",
		Question = "Open which worktree?",
		Source = function(query, page)
			local found = {}
			for _, name in WORKTREES do
				if query == "" or string.find(name, query, 1, true) then
					table.insert(found, name)
				end
			end
			local choices = {}
			for n = (page - 1) * 100 + 1, math.min(page * 100, #found) do
				table.insert(choices, { Id = found[n], Label = found[n] })
			end
			return { Choices = choices, More = page * 100 < #found }
		end,
	})
	Said:Set(a.Outcome .. " " .. tostring(a.Value))
end)

-- Completes /worktree's name argument from the same list, at most 5.
Input:Complete("worktree", function(arg, partial, thread)
	if arg ~= "name" then
		return {}
	end
	local found = {}
	for _, name in WORKTREES do
		if string.sub(name, 1, #partial) == partial then
			table.insert(found, { Id = name, Label = name, Detail = thread })
			if #found == 5 then
				break
			end
		end
	end
	return found
end)

-- A completer that fails.
Input:Complete("hello", function()
	error("no index yet")
end)

Input:Key("jump", function()
	return "jumped"
end)

h7:GetService("Plugins"):Export({
	Said = function()
		return Said:Get()
	end,
	Typed = function()
		return Typed:Get()
	end,
	Closed = function()
		return Closed:Get()
	end,
})
