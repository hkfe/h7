-- Scrubs what /dispatch posts publicly: home paths, user names, emails,
-- tokens and keys, and account or session ids. Used on everything that
-- goes into an issue: the report, the debug details, the model's summary.
--
--   local sanitize = h7.require("dispatch/sanitize")
--   sanitize.scrub(text, { "extra-name" })  -- the text, scrubbed

local sanitize = {}

-- Folder names under C:\Users or /home that are not a person.
local NOT_A_USER = {
  ["public"] = true,
  ["default"] = true,
  ["default user"] = true,
  ["all users"] = true,
  ["shared"] = true,
  ["<user>"] = true,
}

-- A Lua pattern that matches `text` literally, in any case.
local function caseless(text: string): string
  return (string.gsub(text, ".", function(c)
    if string.match(c, "%a") then
      return "[" .. string.lower(c) .. string.upper(c) .. "]"
    elseif string.match(c, "%p") then
      return "%" .. c
    end
    return c
  end))
end

-- A folder name that may hold spaces, but not other separators.
local SPACED_NAME = "[^\\/%c\"'`:;,]+"

-- The user names that appear in home paths in `text`.
local function users_in(text: string): { string }
  local found = {}
  local seen = {}
  local function add(name: string)
    local lower = string.lower(name)
    if #name >= 2 and not NOT_A_USER[lower] and not seen[lower] then
      seen[lower] = true
      table.insert(found, name)
    end
  end
  -- Windows user names may have spaces (`C:\Users\John Smith\x`): with a
  -- drive and a separator after it, the name runs to that separator.
  -- Added first so the whole name goes before its first word.
  for name in string.gmatch(text, "%a:[\\/]+[Uu][Ss][Ee][Rr][Ss][\\/]+(" .. SPACED_NAME .. ")[\\/]") do
    if string.find(name, " ", 1, true) and string.match(name, "^%S.*%S$") then
      add(name)
    end
  end
  for name in string.gmatch(text, "[Uu][Ss][Ee][Rr][Ss][\\/]+([^\\/%s\"'`:;,]+)") do
    add(name)
  end
  for name in string.gmatch(text, "/home/([^/%s\"'`:;,]+)") do
    add(name)
  end
  return found
end

-- Replaces each match of `pattern` for which `keep(match)` is false.
local function replace(text: string, pattern: string, with: string, keep: ((string) -> boolean)?): string
  return (string.gsub(text, pattern, function(found)
    if keep and keep(found) then
      return found
    end
    return with
  end))
end

-- Has letters and digits both: random, not a word or a number.
local function mixed(s: string): boolean
  return string.find(s, "%d") ~= nil and string.find(s, "%a") ~= nil
end

local SECRET_KEYS = {
  "token", "secret", "password", "passwd", "apikey", "api_key", "api-key",
  "authorization", "cookie", "session_key", "private_key", "credential",
}

-- Key name endings that mean a password: `DB_PASS`, `PGPASS`, `MYSQL_PWD`.
local SECRET_ENDINGS = { "pass", "pwd" }

local function secret_key(key: string): boolean
  local lower = string.lower(key)
  for _, k in SECRET_KEYS do
    if string.find(lower, k, 1, true) then
      return true
    end
  end
  for _, k in SECRET_ENDINGS do
    if string.sub(lower, -#k) == k then
      return true
    end
  end
  return false
end

function sanitize.scrub(text: string?, extra_names: { string }?): string
  local out = text or ""
  local names = users_in(out)
  for _, name in extra_names or {} do
    if #name >= 2 then
      table.insert(names, name)
    end
  end

  -- Keys and tokens first, before other rules cut them up.
  out = replace(out, "%-%-%-%-%-BEGIN [%u ]*PRIVATE KEY%-%-%-%-%-.-%-%-%-%-%-END [%u ]*PRIVATE KEY%-%-%-%-%-", "<private key>")
  out = replace(out, "eyJ[%w%-_]+%.[%w%-_]+%.[%w%-_]+", "<token>")
  out = replace(out, "github_pat_[%w_]+", "<token>")
  out = replace(out, "gh[pousr]_[%w]+", "<token>")
  out = replace(out, "sk%-ant%-[%w%-_]+", "<token>")
  out = replace(out, "sk%-[%w%-_]+", "<token>", function(s)
    return #s < 20
  end)
  out = replace(out, "xox[abprs]%-[%w%-]+", "<token>")
  out = replace(out, "AKIA[%u%d]+", "<token>", function(s)
    return #s ~= 20
  end)
  out = (string.gsub(out, "([Bb][Ee][Aa][Rr][Ee][Rr])%s+([%w%-%._~%+/]+=*)", function(word, value)
    if #value >= 16 then
      return word .. " <token>"
    end
    return nil
  end))
  -- `token=...`, `"password": "..."`, `API_KEY: ...`
  out = (string.gsub(out, "([%w_%-]+)([\"']?%s*[=:]%s*[\"']?)([^%s\"',;&]+)", function(key, sep, value)
    local lower = string.lower(value)
    local scheme = lower == "bearer" or lower == "basic" or lower == "token"
    if secret_key(key) and not scheme and value ~= "<token>" and value ~= "<redacted>" then
      return key .. sep .. "<redacted>"
    end
    return nil
  end))
  -- `mysql -phunter2`: the password glued to `-p`.
  out = (string.gsub(out, "(mysql[%w%-]*%s[^\r\n|;&]-%s%-p)([^%s\"';&|]+)", "%1<redacted>"))
  -- URLs with a user and password in them.
  out = (string.gsub(out, "(%a[%w%+%.%-]*://)[^/%s@:]+:[^/%s@]+@", "%1<redacted>@"))

  -- Emails.
  out = replace(out, "[%w%._%%%+%-]+@[%w%-]+%.[%w%.%-]*%a%a", "<email>")

  -- Ids: UUIDs (sessions, chats, accounts), prefixed account ids, long
  -- numbers (Discord, account numbers).
  local hex4 = "%x%x%x%x"
  local uuid = hex4 .. hex4 .. "%-" .. hex4 .. "%-" .. hex4 .. "%-" .. hex4 .. "%-" .. hex4 .. hex4 .. hex4
  out = replace(out, uuid, "<id>")
  out = replace(out, "%f[%w](acct_[%w]+)", "<id>")
  out = replace(out, "%f[%w](org%-[%w]+)", "<id>", function(s)
    return not mixed(string.sub(s, 5))
  end)
  out = replace(out, "%f[%w](user_[%w]+)", "<id>", function(s)
    return not mixed(string.sub(s, 6))
  end)
  out = replace(out, "%f[%d]%d%d%d%d%d%d%d%d%d%d%d%d%d%d%d+%f[%D]", "<id>")

  -- Long random strings (keys we do not know by name).
  out = replace(out, "[%w%-_%+=]+", "<secret>", function(s)
    return #s < 32 or not mixed(s) or string.find(s, "^<") ~= nil
  end)

  -- Home folders, then the user names in them anywhere else.
  out = (string.gsub(out, "%a:[\\/]+[Uu][Ss][Ee][Rr][Ss][\\/]+(" .. SPACED_NAME .. ")([\\/])", function(name, sep)
    if string.find(name, " ", 1, true) and string.match(name, "^%S.*%S$") and not NOT_A_USER[string.lower(name)] then
      return "~" .. sep
    end
    return nil
  end))
  out = (string.gsub(out, "%a:[\\/]+[Uu][Ss][Ee][Rr][Ss][\\/]+[^\\/%s\"'`:;,]+", function(path)
    local name = string.match(path, "([^\\/]+)$")
    if name and NOT_A_USER[string.lower(name)] then
      return path
    end
    return "~"
  end))
  out = (string.gsub(out, "[\\/][Uu][Ss][Ee][Rr][Ss][\\/]+[^\\/%s\"'`:;,]+", function(path)
    local name = string.match(path, "([^\\/]+)$")
    if name and NOT_A_USER[string.lower(name)] then
      return path
    end
    return "~"
  end))
  out = (string.gsub(out, "/home/[^/%s\"'`:;,]+", "~"))
  for _, name in names do
    out = (string.gsub(out, "%f[%w]" .. caseless(name) .. "%f[%W]", "<user>"))
  end
  return out
end

return sanitize
