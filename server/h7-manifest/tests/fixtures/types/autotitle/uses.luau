--!strict
-- Uses the generated types, so a type the definition files do not export
-- is an error (CI, luau job).
local values: SettingValues? = nil
local key: NumberSettingKey = "every_prompts"
local title: Store_titles? = nil
return { values, key, title }
