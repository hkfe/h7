-- Approval policy: deny lists and ask lists on top of H7's approval gate.
--
-- H7's core decides what "don't ask again" covers; this plugin can only
-- narrow that. A call matching `deny` is refused (Claude is told "denied
-- by approvals: ..."); one matching `ask` is always shown to you, even
-- when a rule you kept would allow it. With nothing configured it changes
-- nothing.
--
-- config.toml:
--   [plugins.approvals]
--   deny = ["Bash(rm -rf *)", "Write(**/.env)", "Edit(**/.env)"]
--   ask  = ["Bash(git push*)", "WebFetch(*.internal)"]
--   offer_scopes = ["session"]   # where "don't ask again" may keep a rule
--
-- A pattern is `Tool` (every call of it) or `Tool(glob)`. The glob is
-- matched against the command (Bash, PowerShell: the whole command and each
-- part of a compound one), the file path (Read, Edit, MultiEdit, Write,
-- NotebookEdit; `\` read as `/` in both, any case on Windows) or the
-- URL's host (WebFetch, any case). A Codex file change (`Patch`) is
-- checked against Patch, Edit, MultiEdit and Write patterns, with each
-- file it changes (and any file it moves one to) as a path: it is denied
-- or asked about when any one of them matches. `*` is any run of characters (in a
-- path, within one folder), `**` any run across folders, `?` one
-- character. A compound command is split at `;`, `&`, `|` and line
-- breaks even inside quotes: a part may match that is only quoted text,
-- so a list asks or denies more, never less.
--
-- Lists are a convenience, not a sandbox: a command can reach the same
-- thing in ways a glob does not see (a script, a variable, `$(...)`).
--
-- With empty lists nothing is registered, so approvals never wait for
-- plugins; lists added later are picked up at the next message.
--
-- H7 installs this file as <h7-home>/scripts/approvals/init.luau.

local SHELLS = { Bash = true, PowerShell = true }
local FILE_TOOLS = { Read = true, Edit = true, MultiEdit = true, Write = true, NotebookEdit = true }
-- The tools whose patterns a Codex `Patch` (a change to several files)
-- is checked against.
local PATCH_AS = { "Patch", "Edit", "MultiEdit", "Write" }
local SCOPES = { session = true, folder = true, global = true }
local windows = h7.about().os == "windows"

-- The byte after the UTF-8 character that starts at byte `t`.
local function after(text: string, t: number): number
  local b = string.byte(text, t)
  if b == nil or b < 0xC0 then
    return t + 1
  end
  local n = if b >= 0xF0 then 4 elseif b >= 0xE0 then 3 else 2
  return math.min(t + n, #text + 1)
end

-- Whether all of `text` matches glob `pat`. In a path, `*` and `?` stop
-- at `/`, and a `**/` folder also matches no folder at all. Each
-- (pattern, text) position is tried once, so many stars stay quick.
local function glob(pat: string, text: string, path: boolean): boolean
  local seen = {}
  local width = #text + 2
  local from: (number, number) -> boolean

  local function step(p: number, t: number): boolean
    if p > #pat then
      return t > #text
    end
    local c = string.sub(pat, p, p)
    if c == "*" then
      if string.sub(pat, p + 1, p + 1) == "*" then
        local rest = p + 2
        local whole = path
          and (p == 1 or string.sub(pat, p - 1, p - 1) == "/")
          and string.sub(pat, rest, rest) == "/"
        if whole and from(rest + 1, t) then
          return true
        end
        for k = t, #text + 1 do
          if from(rest, k) then
            return true
          end
        end
        return false
      end
      for k = t, #text + 1 do
        if from(p + 1, k) then
          return true
        end
        if path and string.sub(text, k, k) == "/" then
          return false
        end
      end
      return false
    elseif c == "?" then
      if t > #text or (path and string.sub(text, t, t) == "/") then
        return false
      end
      return from(p + 1, after(text, t))
    elseif string.sub(text, t, t) ~= c then
      return false
    end
    return from(p + 1, t + 1)
  end

  from = function(p: number, t: number): boolean
    local key = p * width + t
    local known = seen[key]
    if known == nil then
      known = step(p, t)
      seen[key] = known
    end
    return known
  end

  return from(1, 1)
end

-- `Tool(glob)` as its tool and glob; a bare `Tool` has no glob.
local function parse(spec: string): (string?, string?)
  local tool, inner = string.match(spec, "^%s*([%w_%-%*]+)%((.*)%)%s*$")
  if tool then
    return tool, inner
  end
  return string.match(spec, "^%s*([%w_%-%*]+)%s*$"), nil
end

-- A file path as globs see it: `/` for `\`, any case on Windows.
local function as_path(file: string): string
  file = string.gsub(file, "\\", "/")
  return if windows then string.lower(file) else file
end

-- What a call's glob is matched against: commands (a compound one also
-- part by part), a path, or a host. Empty for any other tool.
local function subjects(tool: string, input: any): ({ string }, boolean)
  if type(input) ~= "table" then
    return {}, false
  end
  if SHELLS[tool] and type(input.command) == "string" then
    local all = { input.command }
    for part in string.gmatch(input.command, "[^;&|\n]+") do
      local trimmed = string.match(part, "^%s*(.-)%s*$")
      if trimmed ~= "" and trimmed ~= input.command then
        table.insert(all, trimmed)
      end
    end
    return all, false
  end
  if FILE_TOOLS[tool] then
    local file = if tool == "NotebookEdit" then input.notebook_path else input.file_path
    if type(file) ~= "string" then
      return {}, true
    end
    return { as_path(file) }, true
  end
  if tool == "Patch" then
    local all = {}
    if type(input.changes) == "table" then
      for _, change in input.changes do
        if type(change) == "table" then
          local kind = if type(change.kind) == "table" then change.kind else {}
          for _, file in { change.path or false, kind.move_path or false, kind.movePath or false } do
            if type(file) == "string" then
              table.insert(all, as_path(file))
            end
          end
        end
      end
    end
    return all, true
  end
  if tool == "WebFetch" and type(input.url) == "string" then
    local host = string.match(input.url, "^%a[%w+.%-]*://([^/?#]+)")
    if host then
      host = string.gsub(host, "^.*@", "")
      host = string.gsub(host, ":%d+$", "")
      return { string.lower(host) }, false
    end
  end
  return {}, false
end

-- Whether a pattern's tool part covers `tool`.
local function names(want: string, tool: string): boolean
  if tool == "Patch" then
    for _, name in PATCH_AS do
      if glob(want, name, false) then
        return true
      end
    end
    return false
  end
  return glob(want, tool, false)
end

-- The first pattern of `list` the call matches, if any.
local function matching(list: any, tool: string, input: any): string?
  if type(list) ~= "table" then
    return nil
  end
  local texts, path = subjects(tool, input)
  for _, spec in list do
    if type(spec) == "string" then
      local want, pat = parse(spec)
      if want and names(want, tool) then
        if pat == nil then
          return spec
        end
        if path then
          pat = string.gsub(pat, "\\", "/")
          if windows then
            pat = string.lower(pat)
          end
        elseif tool == "WebFetch" then
          pat = string.lower(pat)
        end
        for _, text in texts do
          if glob(pat, text, path) then
            return spec
          end
        end
      end
    end
  end
  return nil
end

-- `offer_scopes`, if set: the known scope names it lists.
local function scopes(value: any): { string }?
  if type(value) ~= "table" then
    return nil
  end
  local kept = {}
  for _, name in value do
    if type(name) == "string" and SCOPES[name] then
      table.insert(kept, name)
    end
  end
  return kept
end

local function decide(req)
  local denied = matching(h7.config("plugins.approvals.deny"), req.tool, req.input)
  if denied then
    return { verdict = "deny", reason = "matches " .. denied }
  end
  local offer_scopes = scopes(h7.config("plugins.approvals.offer_scopes"))
  local offer = if offer_scopes then { scopes = offer_scopes } else nil
  if matching(h7.config("plugins.approvals.ask"), req.tool, req.input) then
    return { verdict = "ask", offer = offer }
  end
  if offer then
    return { offer = offer }
  end
  return nil
end

-- Whether the user set anything for this plugin.
local function configured(): boolean
  local function some(value: any): boolean
    return type(value) == "table" and next(value) ~= nil
  end
  return some(h7.config("plugins.approvals.deny"))
    or some(h7.config("plugins.approvals.ask"))
    or type(h7.config("plugins.approvals.offer_scopes")) == "table"
end

local hooked = false
local function hook()
  if not hooked and configured() then
    hooked = true
    h7.approvals.on_request(decide)
  end
end

hook()
if not hooked then
  h7.on("user", function()
    hook()
  end)
end

return {
  glob = glob,
  matching = matching,
}
