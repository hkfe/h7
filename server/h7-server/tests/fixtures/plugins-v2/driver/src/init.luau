local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local Sessions = h7:GetService("Sessions")

-- Every window hears it.
local function say(text: string)
	UI:Toast(nil, text)
end

Sessions.UserSent:Connect(function(_session, message)
	say("sent " .. message.Text .. " from " .. message.From)
end)

Sessions.TurnEnded:Connect(function(_session, result)
	say(
		"ended "
			.. tostring(result.Id)
			.. " at "
			.. tostring((result.AtMs or 0) > 0)
			.. " model "
			.. tostring(result.Model ~= nil)
			.. " interrupted "
			.. tostring(result.Interrupted)
	)
end)

Input:Command({
	Name = "say",
	Run = function(inv)
		inv.Session:Send(inv.Args)
		say("said " .. inv.Args)
	end,
})

Input:Command({
	Name = "peek",
	Run = function(inv)
		say("queued [" .. table.concat(inv.Session.Queued:Get(), ",") .. "]")
	end,
})
