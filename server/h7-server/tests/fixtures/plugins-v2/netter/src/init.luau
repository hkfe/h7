local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Tasks = h7:GetService("Tasks")
local Net = h7:GetService("Net")

local said = h7.Root:Value("none")

UI:Segment({
	Id = "net",
	Bar = "status",
	Render = function(scope, _win)
		return UI.Text({
			Text = scope:Computed(function(use)
				return "net " .. use(said)
			end),
		})
	end,
})

-- The code of a thrown error, or of a failed Future, or what f gave.
local function try(call, ...)
	local ok, future = pcall(call, Net, ...)
	if not ok then
		return nil, string.match(tostring(future), "h7/[%w_]+") or tostring(future)
	end
	local response, err = future:Await()
	return response, err and err.code
end

Input:Command({
	Name = "net",
	Run = function(inv)
		local at = inv.Args
		Tasks:Spawn(function()
			local out = {}
			local function add(label, response, code)
				table.insert(out, label .. " " .. (code or response.Body))
			end
			add("arr", try(Net.Post, at .. "/echo", h7:Array()))
			add("obj", try(Net.Post, at .. "/echo", { a = h7.null, b = h7:Array({ 1, 2 }) }))
			local head = try(Net.Request, { Url = at .. "/echo", Method = "HEAD" })
			table.insert(out, "head " .. head.Status .. " " .. #head.Body)
			add("small", try(Net.Request, { Url = at .. "/big", MaxBytes = 4 }))
			local put = try(Net.Request, { Url = at .. "/big", Method = "PUT", Body = { 1 }, MaxBytes = 64, TimeoutMs = 5000 })
			table.insert(out, "put " .. put.Status .. " " .. #put.Body)
			local moved = try(Net.Get, at .. "/moved")
			table.insert(out, "moved " .. string.match(moved.Url, "/[^/]+$"))
			add("brew", try(Net.Request, { Url = at .. "/echo", Method = "BREW" }))
			add("cap", try(Net.Request, { Url = at .. "/echo", MaxBytes = 0 }))
			add("fn", try(Net.Post, at .. "/echo", { f = print }))
			table.insert(out, "self " .. h7.Self.Name .. " " .. h7.Self.Version .. " " .. h7.Self.Services.net)
			table.insert(out, "err " .. tostring(h7:Error("gone", { what = "x" })))
			said:Set(table.concat(out, " | "))
		end)
	end,
})
