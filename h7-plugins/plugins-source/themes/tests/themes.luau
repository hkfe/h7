-- The test server's home has no themes folder and no config.toml; these check the commands'
-- answers there. Installing and switching are checked by hand (see README, Tests).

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

t.test("/theme list shows ember in use", function()
    local s = t.session()
    t.command(s, "theme", "list")
    local n = notice_with(s, "themes:")
    t.ok(string.find(n, "* ember", 1, true), n)
end)

t.test("/theme of an unknown name lists what there is", function()
    local s = t.session()
    t.command(s, "theme", "nope")
    local n = notice_with(s, "no theme nope")
    t.ok(string.find(n, "ember", 1, true), n)
end)

t.test("a name with a path in it is refused", function()
    local s = t.session()
    t.command(s, "theme", "../x")
    notice_with(s, "usage: /theme")
end)

t.test("/theme reset without the themes folder says how to make it", function()
    local s = t.session()
    t.command(s, "theme", "reset")
    notice_with(s, "does not exist yet")
end)

t.test("/theme reset of a theme the plugin does not carry is refused", function()
    local s = t.session()
    t.command(s, "theme", "reset nope")
    -- Without the folder the folder comes first; either answer names the problem.
    t.wait_for(function()
        for _, n in t.notices(s) do
            if string.find(n, "does not exist yet", 1, true) or string.find(n, "not one of this plugin's themes", 1, true) then
                return true
            end
        end
        return nil
    end)
end)

t.test("completion offers the subcommands and the themes", function()
    local s = t.session()
    local got = t.complete(s, "theme", "")
    t.ok(table.find(got, "list"), h7.json.encode(got))
    t.ok(table.find(got, "reset"), h7.json.encode(got))
    t.ok(table.find(got, "ember"), h7.json.encode(got))
end)
