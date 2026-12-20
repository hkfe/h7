--!strict
-- expect: '{ callback: () -> () }'
-- Net bodies are JSON: an object holding a function is refused.
local Net = h7:GetService("Net")
local function noop() end
local body: { callback: () -> () } = { callback = noop }
local _f = Net:Post("https://example.com", body)
