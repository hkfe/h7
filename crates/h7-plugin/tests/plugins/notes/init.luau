-- A tool the agent can call to save a note, and /notes to list them in the session.
-- Notes live in this plugin's memory: they last until the server stops or the plugin reloads.
local notes = {}

h7.tool({
    name = "note_add",
    description = "Save a short note for the user. They can list notes with /notes.",
    input_schema = {
        type = "object",
        properties = { text = { type = "string", description = "The note" } },
        required = { "text" },
    },
}, function(input)
    if type(input.text) ~= "string" or input.text == "" then
        error({ code = "invalid_argument", message = "text must be a non-empty string" })
    end
    table.insert(notes, input.text)
    return "saved note " .. #notes
end)

h7.command({ name = "notes", description = "List the saved notes" }, function(_, ctx)
    if #notes == 0 then
        ctx.notice("no notes")
        return
    end
    local lines = {}
    for i, note in notes do
        lines[i] = i .. ". " .. note
    end
    ctx.notice(table.concat(lines, "\n"))
end)

h7.status(function()
    if #notes == 0 then return nil end
    return #notes .. (#notes == 1 and " note" or " notes")
end)
