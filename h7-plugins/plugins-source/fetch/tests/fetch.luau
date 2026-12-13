-- Offline checks: every case here is refused or answered before any request leaves the machine.

local function tool_result(events)
    for _, e in events do
        if e.type == "tool_result" then
            return e
        end
    end
    return nil
end

local function call(s, input)
    local events = t.turn(s, "call web_fetch " .. h7.json.encode(input), { approve = true })
    return t.ok(tool_result(events), "a tool result")
end

t.test("a host off the approved list is refused with the list", function()
    local s = t.session()
    local r = call(s, { url = "https://evil.example.net/page" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "evil.example.net is not on the fetch plugin's approved hosts", 1, true), r.output)
    t.ok(string.find(r.output, "docs.rs", 1, true), r.output)
end)

t.test("a subdomain of an exact host is not approved", function()
    local s = t.session()
    local r = call(s, { url = "https://evil.docs.rs/" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "not on the fetch plugin's approved hosts", 1, true), r.output)
end)

t.test("plain http, other schemes and user names are refused", function()
    local s = t.session()
    local r = call(s, { url = "http://docs.rs/serde" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "plain http:// is refused", 1, true), r.output)
    r = call(s, { url = "ftp://docs.rs/serde" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "only https:// pages", 1, true), r.output)
    r = call(s, { url = "https://user:pw@docs.rs/serde" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "user name or password", 1, true), r.output)
    r = call(s, { url = "docs.rs/serde" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "not a URL", 1, true), r.output)
end)

t.test("a call without a url is an error", function()
    local s = t.session()
    local r = call(s, {})
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "needs a url", 1, true), r.output)
end)

t.test("/fetch without a URL shows the usage and the hosts", function()
    local s = t.session()
    t.command(s, "fetch", "")
    local notice = t.wait_for(function()
        for _, n in t.notices(s) do
            if string.find(n, "usage: /fetch", 1, true) then
                return n
            end
        end
        return nil
    end)
    t.ok(string.find(notice, "developer.mozilla.org", 1, true), notice)
end)

t.test("/fetch of a host off the list says why", function()
    local s = t.session()
    t.command(s, "fetch", "https://example.org/")
    t.wait_for(function()
        for _, n in t.notices(s) do
            if string.find(n, "example.org is not on the fetch plugin's approved hosts", 1, true) then
                return true
            end
        end
        return nil
    end)
end)

t.test("an approved host on another port is refused", function()
    local s = t.session()
    local r = call(s, { url = "https://docs.rs:8443/serde" })
    t.eq(r.is_error, true)
    t.ok(string.find(r.output, "not on the fetch plugin's approved hosts", 1, true), r.output)
end)
