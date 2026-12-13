-- Scrubs text before it goes to the public issue tracker: secrets, e-mail addresses, the
-- user's home directory and name, and absolute paths outside the repository.
--
-- scrub(text, env) with env = { home = "C:\\Users\\me" | nil, user = "me" | nil, repos = { root, ... } }

local REDACTED = "<redacted>"

-- A Lua pattern that matches `s` literally.
local function escape(s)
    return (string.gsub(s, "[%^%$%(%)%%%.%[%]%*%+%-%?]", "%%%0"))
end

-- The same pattern, matching letters in either case.
local function nocase(pattern)
    return (string.gsub(pattern, "%a", function(c)
        return "[" .. string.lower(c) .. string.upper(c) .. "]"
    end))
end

-- A replacement string for gsub that is used as it is.
local function literal(s)
    return (string.gsub(s, "%%", "%%%%"))
end

local function secret_name(name)
    local n = string.lower(name)
    if string.find(n, "token", 1, true) or string.find(n, "secret", 1, true)
        or string.find(n, "passw", 1, true) or string.find(n, "credential", 1, true)
        or string.find(n, "apikey", 1, true) or string.find(n, "api_key", 1, true)
        or string.find(n, "api-key", 1, true) or string.find(n, "private", 1, true)
        or n == "auth" or string.find(n, "authorization", 1, true) or n == "cookie"
    then
        return true
    end
    -- OPENAI_KEY, access-key, key
    return n == "key" or string.find(n, "[_%-%.]key$") ~= nil
end

local function long_enough(min)
    return function(m)
        if #m >= min then
            return REDACTED
        end
        return nil
    end
end

local function redact_secrets(t)
    t = string.gsub(t, "%-%-%-%-%-BEGIN [%u ]*PRIVATE KEY%-%-%-%-%-.-%-%-%-%-%-END [%u ]*PRIVATE KEY%-%-%-%-%-",
        "<redacted key>")
    t = string.gsub(t, "([Bb][Ee][Aa][Rr][Ee][Rr]%s+)[%w%-%._~%+/]+=*", "%1" .. REDACTED)
    t = string.gsub(t, "([Bb][Aa][Ss][Ii][Cc]%s+)[%w%+/]+=*", function(prefix, _)
        return prefix .. REDACTED
    end)
    -- name = value, name: value, "name": "value"
    t = string.gsub(t, "([%w_%-%.]+)([\"']?%s*[:=]%s*)([\"']?)([^%s\"',;&]+)", function(name, sep, quote, value)
        if secret_name(name) and value ~= REDACTED then
            return name .. sep .. quote .. REDACTED
        end
        return nil
    end)
    -- Known token shapes.
    t = string.gsub(t, "sk%-[%w_%-]+", long_enough(20))
    t = string.gsub(t, "gh[pousr]_%w+", long_enough(20))
    t = string.gsub(t, "github_pat_[%w_]+", long_enough(20))
    t = string.gsub(t, "glpat%-[%w_%-]+", long_enough(20))
    t = string.gsub(t, "xox[abprs]%-[%w%-]+", long_enough(15))
    t = string.gsub(t, "AKIA[%u%d]+", long_enough(20))
    t = string.gsub(t, "AIza[%w_%-]+", long_enough(30))
    t = string.gsub(t, "eyJ[%w_%-]+%.[%w_%-]+%.[%w_%-]*", REDACTED)
    -- Long hex, or long base64-looking runs that mix upper case, lower case and digits.
    t = string.gsub(t, "[%w%+=_%-]+", function(m)
        if #m < 32 then
            return nil
        end
        if string.match(m, "^%x+$") then
            return REDACTED
        end
        if string.find(m, "%u") and string.find(m, "%l") and string.find(m, "%d") then
            return REDACTED
        end
        return nil
    end)
    -- E-mail addresses; git@host is an SSH remote, not an address.
    t = string.gsub(t, "([%w%.%%%+_%-]+)@([%w%-]+%.[%w%.%-]*%a)", function(user, _)
        if user == "git" then
            return nil
        end
        return "<email>"
    end)
    return t
end

local function variants(root)
    local trimmed = (string.gsub(root, "[\\/]+$", ""))
    return {
        trimmed,
        (string.gsub(trimmed, "\\", "/")),
        (string.gsub(trimmed, "/", "\\")),
    }
end

local function scrub(text, env)
    env = env or {}
    local t = redact_secrets(text)

    -- URLs keep their slashes: set them aside while paths are handled (file: URLs are paths).
    local urls = {}
    t = string.gsub(t, "(%a[%w%+%.%-]*)(://[^%s<>\"'`)]+)", function(scheme, rest)
        if string.lower(scheme) == "file" then
            return nil
        end
        table.insert(urls, scheme .. rest)
        return "\1" .. #urls .. "\2"
    end)

    -- Paths inside the repository become relative to it.
    for _, root in ipairs(env.repos or {}) do
        if type(root) == "string" and #root > 3 then
            for _, v in ipairs(variants(root)) do
                local pattern = nocase(escape(v))
                t = string.gsub(t, pattern .. "[\\/]", "<repo>/")
                t = string.gsub(t, pattern, "<repo>")
            end
        end
    end

    -- The home directory becomes ~, the detected one and anybody's.
    if env.home and #env.home > 3 then
        for _, v in ipairs(variants(env.home)) do
            t = string.gsub(t, nocase(escape(v)), "~")
        end
    end
    t = string.gsub(t, "%a:[\\/][Uu][Ss][Ee][Rr][Ss][\\/][^\\/%s\"'<>|]+", "~")
    t = string.gsub(t, "([^%w])/home/[^/%s\"'<>]+", "%1~")
    t = string.gsub(t, "^/home/[^/%s\"'<>]+", "~")
    t = string.gsub(t, "([^%w:])/Users/[^/%s\"'<>]+", "%1~")
    t = string.gsub(t, "^/Users/[^/%s\"'<>]+", "~")

    -- Other absolute paths are dropped. A leading space gives every path a character before it.
    t = " " .. t
    t = string.gsub(t, "([^%w])%a:[\\/][^%s\"'<>|`]*", "%1<path>")
    t = string.gsub(t, "([%s\"'(=])\\\\[%w%._%-]+\\[^%s\"'<>|`]*", "%1<path>")
    t = string.gsub(t, "([%s\"'(=])/[%w%._%-]+/[^%s\"'<>`]*", "%1<path>")
    t = string.sub(t, 2)

    t = string.gsub(t, "\1(%d+)\2", function(i)
        return urls[tonumber(i)]
    end)

    -- The user name, as a whole word, in any case.
    if env.user and #env.user >= 3 then
        t = string.gsub(t, "%f[%w]" .. nocase(escape(env.user)) .. "%f[%W]", "<user>")
    end
    return t
end

return { scrub = scrub, REDACTED = REDACTED, escape = escape, literal = literal }
