-- The scrubber: takes home paths, user names, emails, tokens and keys,
-- and account or session ids out of text before it leaves the machine
-- (a bug report). Pure: no h7 API, no I/O.
--
--   scrub(text, { "extra-name" })  -- the text, scrubbed
--   names(text)                    -- the user names in its home paths
--
-- h7 bug runs it in a sandboxed Luau of its own (server/h7-server/src/scrub.rs);
-- plugins run it as Secrets:Redact and Secrets:NamesIn (src/scrub.rs).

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
      -- A domain or renamed machine's profile folder (`alice.CORP`,
      -- `alice.PC-1`): the bare name goes too.
      local base = string.match(name, "^(.+)%.[%u%d%-]+$")
      if base then
        add(base)
      end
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

-- The user names in home paths in `text`, to pass to `scrub` for another
-- text: a title is scrubbed of the name its body's path gives away.
function sanitize.names(text: string?): { string }
  return users_in(text or "")
end

-- A byte that is part of a word: a letter, a digit, or any byte of a
-- non-ASCII (UTF-8) character. Lua's %w is ASCII only, so %f[%w] never
-- sees a word start before `José` or `田中`, nor a word end after `Zoë`.
local function word_byte(text: string, i: number): boolean
  if i < 1 then
    return false
  end
  local b = string.byte(text, i)
  return b ~= nil and (b >= 128 or string.match(string.char(b), "%w") ~= nil)
end

-- Replaces `name`, in any case, with `<user>` where it stands as a whole word.
local function replace_name(text: string, name: string): string
  if name == "" then
    return text
  end
  local pattern = caseless(name)
  local parts = {}
  local done = 1
  local from = 1
  while true do
    local s, e = string.find(text, pattern, from)
    if not s then
      break
    end
    if not word_byte(text, s - 1) and not word_byte(text, e + 1) then
      table.insert(parts, string.sub(text, done, s - 1))
      table.insert(parts, "<user>")
      done = e + 1
      from = e + 1
    else
      from = s + 1
    end
  end
  table.insert(parts, string.sub(text, done))
  return table.concat(parts)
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

-- Authorization schemes: the word after one is the credential.
local SCHEMES = {
  basic = true, bearer = true, token = true, digest = true, negotiate = true, ntlm = true,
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
    if #name >= 2 and not NOT_A_USER[string.lower(name)] then
      table.insert(names, name)
    end
  end
  -- Longest first: `John Smith` goes whole before `John` alone.
  table.sort(names, function(a, b)
    return #a > #b
  end)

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
  -- Webhook URLs: the path is the secret.
  out = (string.gsub(out, "(hooks%.slack%.com/services/)[%w/]+", "%1<token>"))
  out = (string.gsub(out, "(discord[%w%.]*%.com/api/webhooks/)[%w%-_/]+", "%1<token>"))
  -- `Authorization: <scheme> <anything>`: the credential, whatever its length.
  out = (string.gsub(out, "([Aa][Uu][Tt][Hh][Oo][Rr][Ii][Zz][Aa][Tt][Ii][Oo][Nn][\"']?%s*[=:]%s*[\"']?)(%a+)%s+([^%s\"']+)", function(head, scheme, value)
    if not SCHEMES[string.lower(scheme)] or value == "<token>" then
      return nil
    end
    return head .. scheme .. " <token>"
  end))
  out = (string.gsub(out, "([Bb][Ee][Aa][Rr][Ee][Rr])%s+([%w%-%._~%+/]+=*)", function(word, value)
    if #value >= 16 then
      return word .. " <token>"
    end
    return nil
  end))
  -- `Basic <base64>` outside a header (`alice:hunter2` is 20 characters).
  out = (string.gsub(out, "([Bb][Aa][Ss][Ii][Cc])%s+([%w%+/]+=*)", function(word, value)
    if #value >= 8 and (mixed(value) or string.find(value, "=$") ~= nil) then
      return word .. " <token>"
    end
    return nil
  end))
  -- `--password hunter2`, `--api-key v`: the argument after a secret flag.
  out = (string.gsub(out, "(%f[%w%-]%-%-[%w_%-]+)(%s+[\"']?)([^%s\"',;&|)]+)", function(flag, sep, value)
    if secret_key(flag) and not string.find(value, "^[<%-]") and not string.find(value, "^%d+$") then
      return flag .. sep .. "<redacted>"
    end
    return nil
  end))
  -- `curl -u admin:hunter2`, `--user admin:hunter2`, `--proxy-user u:p`:
  -- the password after the user name (not `docker -u 1000:1000`).
  local function user_pass(head, value)
    if string.find(value, "^[</]") or string.find(value, "^%d+$") then
      return nil
    end
    return head .. "<redacted>"
  end
  out = (string.gsub(out, "(%f[%-%w]%-u%s*[\"']?[^%s\"':]+:)([^%s\"']+)", user_pass))
  out = (string.gsub(out, "(%f[%-%w]%-%-[%w%-]*user[=%s]+[\"']?[^%s\"':]+:)([^%s\"']+)", user_pass))
  -- `sshpass -p S3cret`: the password of `-p`, in the command that has it.
  out = (string.gsub(out, "[^\n;&|]+", function(command)
    if string.find(command, "%f[%w]sshpass%f[%W]") then
      return (string.gsub(command, "(%f[%-%w]%-p%s*[\"']?)([^%s\"']+)", "%1<redacted>"))
    end
    return nil
  end))
  -- `aws configure set aws_secret_access_key v`: a secret-named identifier
  -- and a value that is not a plain word or a number.
  out = (string.gsub(out, "(%f[%w][%w]+_[%w_]*)(%s+[\"']?)([^%s\"',;&|)]+)", function(name, sep, value)
    if secret_key(name) and not string.find(value, "^[<%-]") and string.find(value, "%a")
      and not string.find(value, "^%l+$") then
      return name .. sep .. "<redacted>"
    end
    return nil
  end))
  -- `token=...`, `"password": "..."`, `API_KEY: ...`. A value that is not
  -- a secret's is looked at again: in `Error: password=x` or
  -- `url: https://h/?token=x` the secret's key is inside it.
  local function keyed(text: string): string
    local pattern = "([%w_%-]+)([\"']?%s*[=:]%s*[\"']?)([^%s\"',;&]+)"
    local parts = {}
    local at = 1
    while true do
      local first, last, key, sep, value = string.find(text, pattern, at)
      if first == nil then
        break
      end
      local lower = string.lower(value)
      local scheme = lower == "bearer" or lower == "basic" or lower == "token"
      if (secret_key(key) or string.lower(key) == "sig") and not scheme and value ~= "<token>" and value ~= "<redacted>" then
        table.insert(parts, string.sub(text, at, first - 1) .. key .. sep .. "<redacted>")
        at = last + 1
      else
        -- Keep the key and its separator; the value is searched next.
        local value_at = first + #key + #sep
        table.insert(parts, string.sub(text, at, value_at - 1))
        at = value_at
      end
    end
    table.insert(parts, string.sub(text, at))
    return table.concat(parts)
  end
  out = keyed(out)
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
  -- The same with `/`, `.` and `%` in them (base64 keys, URL-encoded
  -- signatures), unless a part is a plain lowercase word, as in a path.
  out = replace(out, "[%w%-_%+=/%.%%]+", "<secret>", function(s)
    if #s < 32 or not mixed(s) or not string.find(s, "[/%.%%]") then
      return true
    end
    for part in string.gmatch(s, "[^/%.%%]+") do
      if string.find(part, "^[%l%-_]+$") and #part >= 3 then
        return true
      end
    end
    return false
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
    out = replace_name(out, name)
  end
  return out
end

return sanitize
