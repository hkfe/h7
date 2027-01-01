-- Fails to load from inside a function, with a value the test puts in
-- secrets.toml: the log and the stop cause keep the message and the
-- traceback, not the value.
local function connect()
	error("connect failed with fake-vault-value-4")
end
connect()
