local case = require("@strutil/case")
return table.freeze({
    shout = function(s) return case.upper(s) .. "!" end,
    -- Proves the module runs in the caller's state: h7.plugin.name is the caller's.
    owner = function() return h7.plugin.name end,
})
