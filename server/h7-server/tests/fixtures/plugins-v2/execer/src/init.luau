local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Exec = h7:GetService("Exec")

Input:Command({
	Name = "probe",
	Description = "Say what git config h7.probe is in this thread",
	Run = function(inv)
		Exec:Run({ Program = "git", Args = { "config", "--get", "h7.probe" }, Session = inv.Session })
			:Then(function(ran, err)
				local out = if ran then (string.gsub(ran.Stdout, "%s+$", "")) else err.code
				UI:Toast(inv.Window, "probe [" .. out .. "]")
			end)
	end,
})

-- Has with a session, an undeclared program, Input, and a refused Env name.
Input:Command({
	Name = "checks",
	Description = "Say what Exec has, refuses and reads from stdin in this thread",
	Run = function(inv)
		local has = tostring(Exec:Has("git", inv.Session)) .. "/" .. tostring(Exec:Has("gh", inv.Session))
		Exec:Run({ Program = "gh", Session = inv.Session }):Then(function(_, denied)
			local stdin = { Program = "git", Args = { "hash-object", "--stdin" }, Input = "hello\n", Session = inv.Session }
			Exec:Run(stdin):Then(function(ran, err)
				local hash = if ran then string.sub(ran.Stdout, 1, 7) else err.code
				local path = { Program = "git", Args = { "version" }, Env = { PATH = "/tmp" }, Session = inv.Session }
				Exec:Run(path):Then(function(_, refused)
					UI:Toast(inv.Window, `checks {has} {denied.code} {hash} {refused.code}`)
				end)
			end)
		end)
	end,
})
