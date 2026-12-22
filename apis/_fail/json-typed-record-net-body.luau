--!strict
-- expect: 'JsonArray | JsonObject | string'
-- The same for a Net body.
local Net = h7:GetService("Net")
local status: { dirty: boolean } = { dirty = true }
local _f = Net:Post("https://example.com", status)
