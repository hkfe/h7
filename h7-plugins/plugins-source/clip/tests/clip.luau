-- The test server has no window that can take the clipboard and no desktop fallback, so a copy
-- comes back as `no_window`; the notices still say what would have been copied and why not.

local function notice_with(s, text)
    return t.wait_for(function()
        for _, n in t.notices(s) do
            if string.find(n, text, 1, true) then
                return n
            end
        end
        return nil
    end)
end

local ANSWER = "Here is the fix:\n\n```rust\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n```\n\nAnd a test:\n\n~~~\nassert_eq!(add(1, 2), 3);\n~~~\n"

t.test("a session without tool calls has no tool output to copy", function()
    local s = t.session()
    t.command(s, "copy", "tool")
    notice_with(s, "no tool output")
end)

t.test("/copy reaches the clipboard step with the last answer", function()
    local s = t.session()
    t.script(s, { { type = "assistant_text", text = ANSWER, partial = false } })
    t.command(s, "copy", "")
    notice_with(s, "no window or desktop can take it")
end)

t.test("/copy code checks the block number", function()
    local s = t.session()
    t.script(s, { { type = "assistant_text", text = ANSWER, partial = false } })
    t.command(s, "copy", "code 3")
    notice_with(s, "has 2 code blocks; give 1 to 2")
    t.command(s, "copy", "code 2")
    notice_with(s, "no window or desktop can take it")
end)

t.test("an answer without code says so", function()
    local s = t.session()
    t.script(s, { { type = "assistant_text", text = "No code here.", partial = false } })
    t.command(s, "copy", "code")
    notice_with(s, "has no code block")
end)

t.test("/copy tool finds the last tool output", function()
    local s = t.session()
    t.turn(s, "tool")
    t.command(s, "copy", "tool")
    notice_with(s, "no window or desktop can take it")
end)

t.test("an unknown word shows the usage", function()
    local s = t.session()
    t.command(s, "copy", "everything")
    notice_with(s, "usage: /copy")
end)
