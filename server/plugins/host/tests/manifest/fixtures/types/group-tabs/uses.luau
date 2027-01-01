--!strict
-- Uses the generated types, so a type the definition files do not export
-- is an error (CI, luau job).
local values: SettingValues? = nil
local key: ListSettingKey = "pinned"
local groups: Exports_groups? = nil
local group: Exports_groups_Group? = nil
return { values, key, groups, group }
