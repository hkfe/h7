-- Masks things that look like API keys in what the agent says, before it is recorded or shown.
-- A key split across two streamed chunks is not caught in the chunks; the final, whole message is.
local patterns = {
    { "sk%-[%w_%-]+", "sk-***" },   -- OpenAI / Anthropic style
    { "ghp_%w+", "ghp_***" },       -- GitHub personal tokens
}

local function mask(text)
    for _, p in patterns do
        text = string.gsub(text, p[1], p[2])
    end
    -- AWS access key ids: AKIA and 16 upper-case letters or digits.
    text = string.gsub(text, "AKIA[%u%d]+", function(id)
        if #id == 20 then return "AKIA***" end
        return id
    end)
    return text
end

h7.on("assistant_text", function(event)
    local masked = mask(event.text)
    if masked ~= event.text then
        event.text = masked
        return event
    end
end)
