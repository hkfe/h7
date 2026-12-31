-- Prints values the test puts in secrets.toml: the log keeps neither.
local Log = h7:GetService("Log")
print("vault fake-vault-value-1 here")
Log:Error("plugin key fake-plugin-key-2 failed", { step = "send" })
