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
