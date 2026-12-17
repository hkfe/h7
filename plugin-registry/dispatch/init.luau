--! permissions: model, run, agents, bypass
--! run: gh, git
-- /dispatch <message>: report a problem with H7 and have it fixed.
--
-- 1. Gathers debug details (H7's version and branch, the system, the
--    chat's model and state, its recent events) and scrubs them, and the
--    message, of home paths, user names, emails, tokens and ids.
-- 2. Asks a small model for a title and a summary (h7.complete).
-- 3. Shows the whole issue in a box: enter posts it, e edits it in the
--    input (send it back with /dispatch edit ...), esc cancels.
-- 4. Files it with your own `gh` on hkfe/h7, labelled `dispatch`.
-- 5. Starts a Claude session of yours in the background, in a fresh git
--    worktree on branch dispatch/<n>-<slug>, that reads the issue and the
--    code, fixes it, reviews its own diff (at most 3 rounds), pushes (to a
--    fork when you cannot push) and opens a pull request that references
--    the issue. ctrl+b shows its progress.
--
-- config.toml:
--   [dispatch]
--   repo = "hkfe/h7"     -- where issues and pull requests go
--   base = "..."         -- the branch to fix; default: the one H7 was built from
--   clone = "..."        -- a clone of the repo to make worktrees in; default:
--                        -- this folder if it is one, else <h7-home>/dispatch/<repo>
--   model = "haiku"      -- the model that writes the summary
--   agent_model = "..."  -- the agent's model; default: yours
--   agent_mode = "..."   -- the agent's permission mode; default:
--                        -- bypassPermissions (it never asks)

local sanitize = h7.require("dispatch/sanitize")
local prompt = h7.require("dispatch/prompt")

local REVIEW_ROUNDS = 3
local WIDTH = 74
local SHOWN = 16
local RECENT = 25

-- ---------------------------------------------------------------- recent events

-- The latest events of each session, by `session:key()`, as short lines.
local recent: { [number]: { string } } = {}

local function one_line(text: string?, n: number): string
  local line = string.gsub(text or "", "%s+", " ")
  line = string.gsub(line, "^ ", "")
  if #line > n then
    line = string.sub(line, 1, n) .. "…"
  end
  return line
end

local function describe(event): string?
  local kind = event.kind
  if kind == "user" then
    return "user: " .. one_line(event.text, 100)
  elseif kind == "tool_call" then
    local input = event.input or {}
    local arg = input.command or input.file_path or input.path or input.pattern or input.description or ""
    return "tool_call: " .. tostring(event.name) .. " " .. one_line(tostring(arg), 80)
  elseif kind == "tool_result" and event.is_error then
    local output = if type(event.output) == "string" then event.output else ""
    return "tool error: " .. one_line(output, 160)
  elseif kind == "notice" and event.level ~= "info" then
    return "notice (" .. tostring(event.level) .. "): " .. one_line(event.text, 160)
  elseif kind == "ended" then
    return "ended: " .. one_line(event.reason, 160)
  elseif kind == "turn_ended" then
    return string.format("turn ended: %.1fs, $%.3f", (event.duration_ms or 0) / 1000, event.cost_usd or 0)
  elseif kind == "approval_needed" then
    return "approval asked: " .. tostring(event.tool)
  elseif kind == "status" then
    return "status: model " .. tostring(event.model or "?") .. ", mode " .. tostring(event.mode)
  end
  return nil
end

h7.on("*", function(event, ctx)
  if not ctx.session then
    return
  end
  local line = describe(event)
  if not line then
    return
  end
  local key = ctx.session:key()
  local list = recent[key] or {}
  table.insert(list, line)
  while #list > RECENT do
    table.remove(list, 1)
  end
  recent[key] = list
end)

-- ---------------------------------------------------------------- details

local function details(ctx): string
  local about = h7.about()
  local lines = {
    "- H7: " .. about.version .. (if about.ref ~= "" then " (built from `" .. about.ref .. "`)" else ""),
    "- System: " .. about.os .. " " .. about.arch,
  }
  local session = ctx.session
  if session then
    local s = session:status()
    local context = ""
    if (s.context_window or 0) > 0 then
      context = string.format(", context %d%%", math.floor(100 * (s.context_tokens or 0) / s.context_window))
    end
    table.insert(lines, "- Model: " .. tostring(s.model or "default") .. ", mode " .. tostring(s.mode)
      .. (if s.effort then ", effort " .. s.effort else ""))
    table.insert(lines, string.format("- Chat: %s%s, cost $%.2f, %d subagents",
      if s.busy then "working" else "idle", context, s.cost_usd or 0, #session:agents()))
    local events = recent[session:key()] or {}
    if #events > 0 then
      table.insert(lines, "")
      table.insert(lines, "Recent events, oldest first:")
      table.insert(lines, "```")
      for _, line in events do
        table.insert(lines, line)
      end
      table.insert(lines, "```")
    end
  else
    table.insert(lines, "- Chat: none open")
  end
  return table.concat(lines, "\n")
end

-- ---------------------------------------------------------------- the preview

local function wrap(text: string, width: number): { string }
  local out = {}
  for line in string.gmatch(text .. "\n", "([^\n]*)\n") do
    if line == "" then
      table.insert(out, "")
    end
    while #line > 0 do
      if utf8.len(line) and (utf8.len(line) :: number) <= width then
        table.insert(out, line)
        break
      end
      local cut = width
      local space = string.find(string.sub(line, 1, width), " [^ ]*$")
      if space and space > width // 2 then
        cut = space
      end
      table.insert(out, (string.gsub(string.sub(line, 1, cut), "%s+$", "")))
      line = string.sub(line, cut + 1)
    end
  end
  return out
end

-- The issue being written in each chat: its repo, title, body and the
-- scroll offset, by session key. Each chat's box is its own view, so one
-- window's enter never posts another's issue.
local drafts: { [string]: any } = {}

-- Files an issue and starts its agent (below).
local post

local function chat_key(ctx): string
  return if ctx.session then ctx.session:key() else ""
end

-- The box's view key: one per chat.
local function view(key: string): string
  return if key == "" then "dispatch" else "dispatch:" .. key
end

local function show(ctx, key: string)
  local draft = drafts[key]
  local name = view(key)
  local lines = {
    { { text = "Title  ", fg = "t3" }, { text = draft.title, fg = "t0b", bold = true } },
    { { text = "Repo   ", fg = "t3" }, { text = draft.repo, fg = "t1" }, { text = "  · label dispatch", fg = "t3" } },
    "",
  }
  local body = wrap(draft.body, WIDTH)
  draft.top = math.max(0, math.min(draft.top or 0, #body - SHOWN))
  for i = draft.top + 1, math.min(#body, draft.top + SHOWN) do
    table.insert(lines, { { text = body[i], fg = "t1" } })
  end
  local more = if #body > SHOWN
    then string.format("  lines %d-%d of %d  ↑↓", draft.top + 1, math.min(#body, draft.top + SHOWN), #body)
    else ""
  ctx.popup(name, {
    title = "Dispatch an issue",
    right = draft.repo,
    footer = "enter post it · e edit · esc cancel" .. more,
    lines = lines,
    width = WIDTH + 4,
  }, function(k, ctx)
    -- this box's own issue; gone (or replaced by a newer one) means stale
    if drafts[key] ~= draft then
      ctx.close(name)
    elseif k == "enter" then
      ctx.close(name)
      drafts[key] = nil
      post(draft, ctx)
    elseif k == "e" then
      -- the edit comes back as a new draft
      ctx.close(name)
      drafts[key] = nil
      ctx.action("compose", "/dispatch edit\n" .. draft.title .. "\n\n" .. draft.body)
    elseif k == "esc" or k == "q" or k == "close" then
      -- on "close" too, so every other window showing the box drops it
      ctx.close(name)
      drafts[key] = nil
      ctx.notify("dispatch: cancelled; nothing was posted")
    elseif k == "down" then
      draft.top += 1
      show(ctx, key)
    elseif k == "up" then
      draft.top -= 1
      show(ctx, key)
    elseif k == "pagedown" then
      draft.top += SHOWN
      show(ctx, key)
    elseif k == "pageup" then
      draft.top -= SHOWN
      show(ctx, key)
    end
  end)
end

-- A chat that is gone (closed, or dropped as idle) takes its draft, its
-- box and its recent events with it. One whose `claude` only ended keeps
-- them: that may be the very problem being reported.
local function gone(_, ctx)
  if not ctx.session then
    return
  end
  recent[ctx.session:key()] = nil
  local key = chat_key(ctx)
  if drafts[key] then
    drafts[key] = nil
    ctx.close(view(key))
  end
end
h7.on("closed", gone)
h7.on("dropped", gone)

-- ---------------------------------------------------------------- filing and fixing

local function setting(key: string, default: string?): string?
  local value = h7.config("dispatch." .. key)
  if type(value) == "string" and value ~= "" then
    return value
  end
  return default
end

local function failed(ctx, step: string, result)
  local why = result.error
  if not why then
    why = one_line(if result.stderr ~= "" then result.stderr else result.stdout, 300)
    why = string.format("exit %s: %s", tostring(result.code), why)
  end
  ctx.notify("dispatch: " .. step .. " failed: " .. sanitize.scrub(why), "error")
end

local function ok(result): boolean
  return result.error == nil and result.code == 0
end

-- Starts the agent in a fresh worktree of `clone` for issue `n`.
local function start_agent(issue, n: number, clone: string, ctx)
  local base = issue.base
  local branch = "dispatch/" .. n .. "-" .. prompt.slug(issue.title)
  local worktrees = h7.fs.join(h7.fs.join(h7.about().home, "dispatch"), "worktrees")
  local path = h7.fs.join(worktrees, n .. "-" .. prompt.slug(issue.title))
  h7.run({ cmd = "git", args = { "fetch", "origin", base }, cwd = clone, timeout = 300 }, function(fetched, ctx)
    if not ok(fetched) then
      return failed(ctx, "git fetch", fetched)
    end
    local add = { "worktree", "add", "-b", branch, path, "origin/" .. base }
    h7.run({ cmd = "git", args = add, cwd = clone, timeout = 300 }, function(added, ctx)
      if not ok(added) then
        return failed(ctx, "git worktree add", added)
      end
      h7.agents.start({
        cwd = path,
        prompt = prompt.agent({ repo = issue.repo, number = n, branch = branch, base = base, rounds = REVIEW_ROUNDS }),
        name = "dispatch #" .. n .. " " .. one_line(issue.title, 40),
        model = setting("agent_model"),
        mode = setting("agent_mode", "bypassPermissions"),
      }, function(started, ctx)
        if started.error then
          return ctx.notify("dispatch: could not start the agent: " .. started.error, "error")
        end
        ctx.notify("dispatch: an agent is fixing #" .. n .. " on " .. branch .. " (ctrl+b shows it)")
      end)
    end)
  end)
end

-- The clone to make worktrees in: dispatch.clone, this folder if it is a
-- clone of the repo, else one under the H7 home (cloned the first time).
local function with_clone(issue, ctx, next)
  local configured = setting("clone")
  if configured then
    return next(configured, ctx)
  end
  h7.run({ cmd = "git", args = { "remote", "get-url", "origin" } }, function(remote, ctx)
    local url = string.lower(remote.stdout or "")
    if ok(remote) and string.find(url, string.lower(issue.repo), 1, true) then
      return h7.run({ cmd = "git", args = { "rev-parse", "--show-toplevel" } }, function(top, ctx)
        if not ok(top) then
          return failed(ctx, "git rev-parse", top)
        end
        next((string.gsub(top.stdout, "%s+$", "")), ctx)
      end)
    end
    local name = string.gsub(issue.repo, "/", "-")
    local dir = h7.fs.join(h7.fs.join(h7.about().home, "dispatch"), name)
    if h7.fs.read(h7.fs.join(dir, ".git")) or h7.fs.read(h7.fs.join(h7.fs.join(dir, ".git"), "HEAD")) then
      return next(dir, ctx)
    end
    ctx.notify("dispatch: cloning " .. issue.repo .. " for the agent, once")
    local clone = { "repo", "clone", issue.repo, dir, "--", "--filter=blob:none" }
    h7.run({ cmd = "gh", args = clone, timeout = 600 }, function(cloned, ctx)
      if not ok(cloned) then
        return failed(ctx, "gh repo clone", cloned)
      end
      next(dir, ctx)
    end)
  end)
end

-- The branch to fix: dispatch.base, else the one H7 was built from if the
-- repo has it, else master.
local function with_base(issue, ctx, next)
  local configured = setting("base")
  if configured then
    return next(configured, ctx)
  end
  local built = h7.about().ref
  if built == "" then
    return next("master", ctx)
  end
  local args = { "api", "repos/" .. issue.repo .. "/branches/" .. built, "--jq", ".name" }
  h7.run({ cmd = "gh", args = args }, function(found, ctx)
    next(if ok(found) then built else "master", ctx)
  end)
end

post = function(issue, ctx)
  ctx.notify("dispatch: filing the issue on " .. issue.repo .. "…")
  local args = { "issue", "create", "--repo", issue.repo, "--title", issue.title, "--body-file", "-" }
  local function created(result, ctx, labelled: boolean)
    if not ok(result) then
      local text = (result.stderr or "") .. (result.error or "")
      if labelled and string.find(string.lower(text), "label", 1, true) then
        -- Only collaborators may label; the issue goes without.
        return h7.run({ cmd = "gh", args = args, input = issue.body, timeout = 120 }, function(again, ctx)
          created(again, ctx, false)
        end)
      end
      return failed(ctx, "gh issue create", result)
    end
    local url = nil
    for line in string.gmatch(result.stdout, "[^\n]+") do
      if string.find(line, "/issues/%d+") then
        url = line
      end
    end
    local n = url and tonumber(string.match(url, "/issues/(%d+)"))
    if not n then
      return failed(ctx, "gh issue create", { code = result.code, stderr = "no issue URL in its output", stdout = "" })
    end
    ctx.notify("dispatch: filed " .. url)
    with_base(issue, ctx, function(base, ctx)
      issue.base = base
      with_clone(issue, ctx, function(clone, ctx)
        start_agent(issue, n, clone, ctx)
      end)
    end)
  end
  local labelled = table.clone(args)
  table.insert(labelled, "--label")
  table.insert(labelled, "dispatch")
  h7.run({ cmd = "gh", args = labelled, input = issue.body, timeout = 120 }, function(result, ctx)
    created(result, ctx, true)
  end)
end

-- ---------------------------------------------------------------- the command

local function edit(text: string, ctx)
  local title, body = string.match(text, "^%s*([^\n]+)\n(.*)$")
  title = title and string.gsub(title, "%s+$", "")
  body = body and string.gsub(string.gsub(body, "^%s+", ""), "%s+$", "")
  if not title or title == "" or not body or body == "" then
    return ctx.notify("dispatch edit: the first line is the title, then the body", "warn")
  end
  local key = chat_key(ctx)
  drafts[key] = {
    repo = setting("repo", "hkfe/h7") :: string,
    -- What the user wrote goes out as they wrote it, scrubbed once more.
    title = sanitize.scrub(title),
    body = sanitize.scrub(body),
    top = 0,
  }
  show(ctx, key)
end

h7.command("dispatch", "Report a problem: files an issue and has an agent fix it", function(args, ctx)
  local message = string.gsub(args or "", "^%s+", "")
  message = string.gsub(message, "%s+$", "")
  if message == "" then
    return ctx.notify("usage: /dispatch <what went wrong>", "warn")
  end
  local rest = string.match(message, "^edit%s*\n(.*)$")
  if rest then
    return edit(rest, ctx)
  end
  local repo = setting("repo", "hkfe/h7") :: string
  local clean = sanitize.scrub(message)
  local info = sanitize.scrub(details(ctx))
  ctx.notify("dispatch: writing the issue…")
  local model = setting("model", "haiku")
  local key = chat_key(ctx)
  h7.complete({ model = model, prompt = prompt.summary(clean, info), max_tokens = 300 }, function(answer, ctx)
    local title, summary = prompt.parse(answer.text)
    title = sanitize.scrub(title or one_line(clean, 70))
    if summary then
      summary = sanitize.scrub(summary)
    else
      summary = "(no summary: " .. sanitize.scrub(answer.error or "the model gave none") .. ")"
    end
    drafts[key] = {
      repo = repo,
      title = title,
      body = prompt.body(clean, summary, info),
      top = 0,
    }
    show(ctx, key)
  end)
end)
