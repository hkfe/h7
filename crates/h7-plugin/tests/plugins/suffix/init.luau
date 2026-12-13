-- Test-only: runs after gatekeeper (name order) and sees its rewrite.
h7.input.on_submit(function(text, ctx)
    if text == "HELLO" then
        return text .. "!"
    end
    return nil
end)
