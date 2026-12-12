-- Test-only: declares settings and reads them live.
h7.setting("greeting", { type = "string", default = "hello", description = "What /greet says" })
h7.setting("loud", { type = "boolean", default = false })
h7.setting("level", { type = "enum", values = { "low", "high" }, default = "low" })
h7.command("greet", function(_, ctx)
    local text = h7.settings.get("greeting")
    if h7.settings.get("loud") then text = string.upper(text) end
    ctx.notice(text .. " " .. h7.settings.get("level"))
end)
