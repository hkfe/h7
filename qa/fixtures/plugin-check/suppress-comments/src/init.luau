--!strict
-- selene: allow(unused_variable)
local x = 1
--# selene: allow(shadowing)
-- stylua: ignore
local t = {1,2}
--[[
selene: allow(unused_variable)
]]
return t
