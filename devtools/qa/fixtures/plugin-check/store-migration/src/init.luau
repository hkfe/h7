--!strict
local Storage = h7:GetService("Storage")
local from = 2
Storage:Migrate("titles", 1, function(old: any): any return old end)
Storage:Migrate("titles", 3, function(old: any): any return old end)
Storage:Migrate("titles", from, function(old: any): any return old end)
Storage:Migrate("other", 1, function(old: any): any return old end)
