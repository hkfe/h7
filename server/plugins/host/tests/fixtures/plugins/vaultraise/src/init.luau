-- Raises from inside a function on a timer, with a value the test puts
-- in secrets.toml: the log keeps the message and the traceback, not the
-- value.
local function send()
	error("send failed with fake-vault-value-3")
end
h7:GetService("Tasks"):Every(250, function()
	send()
end)
