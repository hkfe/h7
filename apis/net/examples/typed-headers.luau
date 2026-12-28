--!strict
-- A typed header map is accepted as it is: Net's header maps are read-only.
local Net = h7:GetService("Net")

local headers: { [string]: string } = { Accept = "application/json" }
local _get = Net:Get("https://api.github.com/x", headers)
local _post = Net:Post("https://api.github.com/x", { title = "hi" }, headers)
local _request = Net:Request({ Url = "https://api.github.com/x", Headers = headers })
