--!strict
-- Optional bool and number settings with no default: nil while unset.
local Settings = h7:GetService("Settings")

local notify: boolean? = Settings:MaybeBool("notify"):Get()
local _notify: boolean = if notify == nil then true else notify
local _limit: ReadValue<number?> = Settings:MaybeNumber("limit")
local _folder: ReadValue<boolean?> = Settings:For("/work/h7"):MaybeBool("notify")
