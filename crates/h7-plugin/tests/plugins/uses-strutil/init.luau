local s = require("@strutil")
h7.tool({ name = "shout", description = "Shouts", input_schema = { type = "object" } }, function(input)
    return s.shout(input.text) .. " from " .. s.owner()
end)
