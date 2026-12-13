-- Test-only: refuses, rewrites and overruns in the pre-send chain.
h7.input.on_submit(function(text, ctx)
    if string.find(text, "password", 1, true) then
        return false, "that looks like a password"
    end
    if string.sub(text, 1, 1) == "!" then
        return string.upper(string.sub(text, 2))
    end
    if text == "spin" then
        while true do
        end
    end
    return nil
end)
