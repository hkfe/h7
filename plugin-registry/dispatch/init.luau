--! permissions: model, run, agents, bypass
--! run: gh, git
-- /dispatch <message>: report a problem with H7 (or ask for something) and
-- have a local agent fix it, without anything to watch.
--
-- 1. Gathers debug details (H7's version and branch, the system, the
--    chat's model and state, its recent events) and scrubs them, and the
--    message, of home paths, user names, emails, tokens and ids. The
--    recent events are only their kinds, tool names and sizes: no prompt,
--    command, path or output of the chat, unless `events = "full"`.
-- 2. Asks a small model for a title, a kind and a summary (h7.complete).
-- 3. Asks once, in one line: `File "[Dispatch] <title>" on hkfe/h7?`.
--    Esc cancels and puts the command back in the input. On Enter, files
--    `[Dispatch] <title>` on hkfe/h7 with your own `gh`, labelled
--    `dispatch`, its body opening with the Automated Internal Dispatch
--    banner.
-- 4. Starts a Claude session of yours in the background, in a fresh git
--    worktree on branch dispatch/<n>, that fixes it, runs the tests and
--    pushes the branch; the H7 Dispatch App opens `[Dispatch #<n>] Fix:
--    <title>` from its last commit (the agent does, if the App has not
--    within 3 minutes). The agent watches CI and fixes it (at most 2
--    rounds). It never merges.
-- 5. Shows one toast, "Dispatched #<n>", and gets out of the way. When the
--    agent is done, one more: the pull request's link, or what failed.
--    H7 fills the pull request's Debug section with the agent's run.
--
-- `/dispatch status` lists this folder's recent dispatches, after cleaning
-- up finished ones: the worktree and branch of each dispatch whose pull
-- request (the App's or yours) is merged or closed go, unless it has
-- uncommitted changes or commits its pull request does not have (kept and
-- reported). `/dispatch clean` does that alone and says what it did.
-- It also runs at load, in the background, once gh and git are allowed.
-- `/dispatch edit` + newline + title + blank line + body files that text
-- as it is (scrubbed), without the model, after the same one-line ask.
--
-- config.toml:
--   [dispatch]
--   repo = "hkfe/h7"     -- where issues and pull requests go
--   base = "..."         -- the branch to fix; default: this folder's branch's
--                        -- upstream on origin when this is a clone of the
--                        -- repo and GitHub has it, else the repo's default
--                        -- (staging for hkfe/h7, whose master only takes
--                        -- releases)
--   clone = "..."        -- a clone of the repo to make worktrees in; default:
--                        -- this folder if it is one, else <h7-home>/dispatch/<repo>
--   model = "haiku"      -- the model that writes the summary
--   agent_model = "..."  -- the agent's model; default: yours
--   agent_mode = "..."   -- the agent's permission mode; default:
--                        -- bypassPermissions (it never asks)
--   events = "full"      -- put the chat's recent prompts, commands, paths
--                        -- and error output in the issue (scrubbed);
--                        -- default: only kinds, tool names and sizes

local sanitize = h7.require("dispatch/sanitize")
local prompt = h7.require("dispatch/prompt")

local REVIEW_ROUNDS = 3
local CI_ROUNDS = 2
local CI_MINUTES = 60
local RECENT = 25
-- The dispatches /dispatch status lists, and the commands a run keeps.
local KEPT = 20
local COMMANDS = 200

-- ---------------------------------------------------------------- small parts

local function one_line(text: string?, n: number): string
  local line = string.gsub(text or "", "%s+", " ")
  line = string.gsub(line, "^ ", "")
  if #line > n then
    -- `n` counts bytes: back up to the start of a character, so the cut
    -- never leaves half of one (which h7.complete and h7.run reject).
    local cut = n
    while cut > 0 do
      local b = string.byte(line, cut + 1)
      if b < 0x80 or b >= 0xC0 then
        break
      end
      cut -= 1
    end
    line = string.sub(line, 1, cut) .. "…"
  end
  return line
end

local function setting(key: string, default: string?): string?
  local value = h7.config("dispatch." .. key)
  if type(value) == "string" and value ~= "" then
    return value
  end
  return default
end

local function ok(result): boolean
  return result.error == nil and result.code == 0
end

-- One short line outside the transcript; a notice where H7 has no toasts.
local function toast(ctx, text: string)
  if not pcall(ctx.action, "toast", text) then
    ctx.notify(text)
  end
end

-- `text` scrubbed of the user's names wherever they are: the one in the
-- H7 home's path (`C:\Users\alice\.h7`), and those in the home paths of
-- `others` (a title is scrubbed of the name only its body's path shows).
local function scrub(text: string?, ...: string): string
  local names = sanitize.names(h7.about().home)
  for _, other in { ... } do
    for _, name in sanitize.names(other) do
      table.insert(names, name)
    end
  end
  return sanitize.scrub(text, names)
end

local function why(result): string
  local text = result.error
  if not text then
    text = one_line(if (result.stderr or "") ~= "" then result.stderr else result.stdout, 160)
    text = string.format("exit %s: %s", tostring(result.code), text)
  end
  return scrub(text)
end

-- Your GitHub login, once read (`gh api user`).
local me: string? = nil

-- `gh pr list` of the pull requests from `branch` of `repo` (any state)
-- that are this dispatch's: from the repo's own branch, which the H7
-- Dispatch App opens, or opened by you (the agent's fallback, or a fork's).
-- `--head` matches the branch name in any fork, so others' are left out.
-- `fields` are the --json fields; `jq` applies to the filtered list.
-- Calls `next(result, ctx)` with gh's result.
local function dispatch_prs(repo: string, branch: string, fields: string, jq: string, cwd: string?, ctx, next)
  local function list(login: string, ctx)
    local mine = '[.[] | select((.isCrossRepository | not) or .author.login == "' .. login .. '")]'
    local args = { "pr", "list", "--repo", repo, "--head", branch, "--state", "all", "--json",
      fields .. ",isCrossRepository,author", "--jq", mine .. jq }
    h7.run({ cmd = "gh", args = args, cwd = cwd }, next)
  end
  if me then
    return list(me, ctx)
  end
  h7.run({ cmd = "gh", args = { "api", "user", "--jq", ".login" }, cwd = cwd }, function(found, ctx)
    local login = if ok(found) then string.match(found.stdout or "", "^%s*([%w%-]+)%s*$") else nil
    if not login and ok(found) then
      return next({ code = 1, stdout = "", stderr = "could not read your GitHub login" }, ctx)
    elseif not login then
      return next(found, ctx)
    end
    me = login
    list(login, ctx)
  end)
end

-- The H7 home in `text` as `<h7-home>`, then scrubbed: what goes public.
-- `scrub` still knows the user name the home's path had.
local function redact(text: string): string
  local home = h7.about().home
  if home ~= "" then
    for _, form in { home, (string.gsub(home, "\\", "/")), (string.gsub(home, "/", "\\")) } do
      local i = string.find(string.lower(text), string.lower(form), 1, true)
      while i do
        text = string.sub(text, 1, i - 1) .. "<h7-home>" .. string.sub(text, i + #form)
        i = string.find(string.lower(text), string.lower(form), i + 9, true)
      end
    end
  end
  return scrub(text)
end

-- ---------------------------------------------------------------- recent events

-- The latest events of each session, by `session:key()`, as short lines:
-- `plain` (kinds, tool names and sizes, nothing the chat said) and `full`
-- (with prompts, commands, paths and error output), for `events = "full"`.
local recent: { [number]: { { plain: string, full: string } } } = {}

local function details(ctx, base: string?): string
  local about = h7.about()
  local lines = {
    "- H7: " .. about.version .. (if about.ref ~= "" then " (built from `" .. about.ref .. "`)" else ""),
    "- System: " .. about.os .. " " .. about.arch,
  }
  if base then
    table.insert(lines, "- Base: " .. base)
  end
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
    local full = setting("events") == "full"
    if #events > 0 then
      table.insert(lines, "")
      table.insert(lines, "Recent events, oldest first:")
      table.insert(lines, "```")
      for _, line in events do
        table.insert(lines, if full then line.full else line.plain)
      end
      table.insert(lines, "```")
    end
  else
    table.insert(lines, "- Chat: none open")
  end
  return table.concat(lines, "\n")
end

-- ---------------------------------------------------------------- the agent's run

-- In the agent's own folder (a worktree H7 made for issue <n>), this
-- plugin also hears the agent's events: it keeps what the pull request's
-- Debug section says about the run, by session key.
local runs: { [number]: any } = {}

local TESTS = {
  "cargo test", "cargo nextest", "bun test", "npm test", "npm run test", "pnpm test", "yarn test",
  "pytest", "-m unittest", "go test", "registry.py check",
}

local function is_test(command: string): boolean
  for _, word in TESTS do
    if string.find(command, word, 1, true) then
      return true
    end
  end
  return false
end

-- The issue a dispatch worktree is for, from the session's folder.
local function dispatch_number(ctx): number?
  if not ctx.session then
    return nil
  end
  local cwd = ctx.session:status().cwd or ""
  return tonumber(string.match(cwd, "[/\\]dispatch[/\\]worktrees[/\\](%d+)[/\\]?$"))
end

-- Fills the run so far into the pull request of `run.number` as a turn
-- ends; one fill at a time. With no pull request yet (the agent stopped
-- before opening it), the next turn's end tries again.
local function finish(run, event, ctx)
  run.filling = true
  local function stop()
    run.filling = false
  end
  local about = h7.about()
  local status = ctx.session:status()
  local info = {
    version = about.version,
    ref = about.ref,
    os = about.os,
    arch = about.arch,
    branch = prompt.branch(run.number),
    model = status.model,
    mode = status.mode,
    effort = status.effort,
    ended = os.time(),
    usage = event.usage,
    cost_usd = event.cost_usd,
    tools = run.tools,
    commands = run.commands,
    tests = run.tests,
    errors = run.errors,
  }
  for _, s in h7.sessions() do
    if s.background and s.cwd == status.cwd then
      info.thread = s.session_id
      info.started = math.floor((s.background.started_at or 0) / 1000)
    end
  end
  if not info.started and event.duration_ms then
    info.started = info.ended - math.floor(event.duration_ms / 1000)
  end
  local repo = setting("repo", "hkfe/h7") :: string
  h7.run({ cmd = "git", args = { "rev-parse", "--short", "HEAD" } }, function(head, ctx)
    info.head = if ok(head) then (string.gsub(head.stdout, "%s+$", "")) else "?"
    local jq = " | .[0] | \"\\(.number) \\(.baseRefName)\""
    dispatch_prs(repo, info.branch, "number,baseRefName", jq, nil, ctx, function(found, ctx)
      local number, base = string.match(if ok(found) then found.stdout else "", "^(%d+) (%S+)")
      if not number then
        return stop()
      end
      info.base = base
      local view = { "pr", "view", number, "--repo", repo, "--json", "body", "--jq", ".body" }
      h7.run({ cmd = "gh", args = view }, function(viewed, ctx)
        if not ok(viewed) then
          return stop()
        end
        -- The base cross-check of the reporter's checkout, from the issue.
        local issue = { "issue", "view", tostring(run.number), "--repo", repo, "--json", "body", "--jq", ".body" }
        h7.run({ cmd = "gh", args = issue }, function(filed, ctx)
          local line = if ok(filed) then string.match("\n" .. filed.stdout, "\n%- Base: ([^\n]+)") else nil
          info.base_check = if line then scrub((string.gsub(line, "%s+$", ""))) else nil
          local body = prompt.with_run(viewed.stdout, prompt.run(info))
          local edit = { "pr", "edit", number, "--repo", repo, "--body-file", "-" }
          h7.run({ cmd = "gh", args = edit, input = body }, stop)
        end)
      end)
    end)
  end)
end

-- Whether this chat is a background session dispatch started, in this
-- folder, with this chat's id (another chat opened in a dispatch worktree
-- is not its agent).
local function is_agent(ctx): boolean
  local status = ctx.session:status()
  local chat = status.session_id
  for _, s in h7.sessions() do
    if s.background and s.background.by == "dispatch" and s.cwd == status.cwd then
      if s.chat_id == chat or (chat and table.find(s.aliases or {}, chat)) then
        return true
      end
    end
  end
  return false
end

local function track(event, ctx)
  local n = dispatch_number(ctx)
  if not n or not is_agent(ctx) then
    return
  end
  local key = ctx.session:key()
  local run = runs[key]
  if not run then
    run = { number = n, tools = {}, commands = {}, tests = {}, errors = {}, pending = {} }
    runs[key] = run
  end
  local kind = event.kind
  if kind == "tool_call" then
    local name = tostring(event.name)
    run.tools[name] = (run.tools[name] or 0) + 1
    local input = event.input or {}
    if name == "Bash" and type(input.command) == "string" and #run.commands < COMMANDS then
      local entry = { text = one_line(redact(input.command), 200), failed = false }
      table.insert(run.commands, entry)
      if is_test(entry.text) then
        table.insert(run.tests, entry)
      end
      run.pending[event.id] = entry
    else
      run.pending[event.id] = { tool = name }
    end
  elseif kind == "tool_result" then
    local entry = run.pending[event.id]
    run.pending[event.id] = nil
    if event.is_error then
      if entry and entry.text then
        entry.failed = true
      end
      local output = if type(event.output) == "string" then event.output else ""
      local what = if entry and entry.tool then entry.tool else "Bash"
      if #run.errors < COMMANDS then
        table.insert(run.errors, what .. ": " .. one_line(redact(output), 200))
      end
    end
  elseif kind == "notice" and event.level ~= "info" then
    table.insert(run.errors, "notice: " .. one_line(redact(event.text or ""), 200))
  elseif kind == "ended" then
    table.insert(run.errors, "ended: " .. one_line(redact(event.reason or ""), 200))
  elseif kind == "turn_ended" and not run.filling then
    -- Every turn's end: a later one (the user says "continue") adds to it.
    finish(run, event, ctx)
  end
end

h7.on("*", function(event, ctx)
  if not ctx.session then
    return
  end
  track(event, ctx)
  local plain = prompt.event(event, false)
  if not plain then
    return
  end
  -- Scrubbed before it is cut: a cut key fails the scrubber's length check.
  local line = { plain = plain, full = prompt.event(event, true, redact) :: string }
  local key = ctx.session:key()
  local list = recent[key] or {}
  table.insert(list, line)
  while #list > RECENT do
    table.remove(list, 1)
  end
  recent[key] = list
end)

-- ---------------------------------------------------------------- dispatches

-- This folder's dispatches, oldest first: {number, title, url, chat,
-- session_id, state = filing | running | done | failed, pr, error}.
local dispatches = {}
-- Chats with a dispatch being filed, and its record: one at a time each.
local filing: { [string]: any } = {}

local function chat_key(ctx): string
  return if ctx.session then tostring(ctx.session:key()) else ""
end

local function remember(record)
  table.insert(dispatches, record)
  while #dispatches > KEPT do
    table.remove(dispatches, 1)
  end
end

local function fail(record, ctx, step: string, text: string)
  record.state = "failed"
  record.error = step .. ": " .. text
  filing[record.chat] = nil
  local which = if record.number then "Dispatch #" .. record.number else "Dispatch"
  toast(ctx, which .. " failed: " .. record.error)
  -- Filed already: the issue must not promise a fix nobody works on.
  if record.number and record.repo then
    local note = "H7 could not start the local agent for this issue ("
      .. sanitize.scrub(record.error) .. "), so no fix is being worked on from this dispatch."
    local comment = { "issue", "comment", tostring(record.number), "--repo", record.repo, "--body-file", "-" }
    h7.run({ cmd = "gh", args = comment, input = note }, function() end)
  end
end

-- Starts the agent in a fresh worktree of `clone` for issue `n`.
local function start_agent(record, issue, clone: string, ctx)
  local n = record.number
  local base = issue.base
  local branch = prompt.branch(n)
  local worktrees = h7.fs.join(h7.fs.join(h7.about().home, "dispatch"), "worktrees")
  local path = h7.fs.join(worktrees, tostring(n))
  h7.run({ cmd = "git", args = { "fetch", "origin", base }, cwd = clone, timeout = 300 }, function(fetched, ctx)
    if not ok(fetched) then
      return fail(record, ctx, "git fetch", why(fetched))
    end
    local add = { "worktree", "add", "-b", branch, path, "origin/" .. base }
    h7.run({ cmd = "git", args = add, cwd = clone, timeout = 300 }, function(added, ctx)
      if not ok(added) then
        return fail(record, ctx, "git worktree add", why(added))
      end
      h7.agents.start({
        cwd = path,
        prompt = prompt.agent({
          repo = issue.repo,
          number = n,
          branch = branch,
          base = base,
          check = issue.check,
          title = prompt.pr_title(n, issue.kind, issue.title),
          rounds = REVIEW_ROUNDS,
          ci_rounds = CI_ROUNDS,
          ci_minutes = CI_MINUTES,
        }),
        name = "dispatch #" .. n .. " " .. one_line(issue.title, 40),
        model = setting("agent_model"),
        mode = setting("agent_mode", "bypassPermissions"),
      }, function(started, ctx)
        if started.error then
          return fail(record, ctx, "the agent", scrub(started.error))
        end
        record.session_id = started.session_id
        record.state = "running"
        filing[record.chat] = nil
        toast(ctx, "Dispatched #" .. n)
      end)
    end)
  end)
end

-- The clone to make worktrees in: dispatch.clone, this folder if it is a
-- clone of the repo, else one under the H7 home (cloned the first time).
local function with_clone(record, issue, ctx, next)
  local configured = setting("clone")
  if configured then
    return next(configured, ctx)
  end
  h7.run({ cmd = "git", args = { "remote", "get-url", "origin" } }, function(remote, ctx)
    if ok(remote) and prompt.same_repo(remote.stdout, issue.repo) then
      return h7.run({ cmd = "git", args = { "rev-parse", "--show-toplevel" } }, function(top, ctx)
        if not ok(top) then
          return fail(record, ctx, "git rev-parse", why(top))
        end
        next((string.gsub(top.stdout, "%s+$", "")), ctx)
      end)
    end
    local name = string.gsub(issue.repo, "/", "-")
    local dir = h7.fs.join(h7.fs.join(h7.about().home, "dispatch"), name)
    if h7.fs.read(h7.fs.join(dir, ".git")) or h7.fs.read(h7.fs.join(h7.fs.join(dir, ".git"), "HEAD")) then
      return next(dir, ctx)
    end
    local clone = { "repo", "clone", issue.repo, dir, "--", "--filter=blob:none" }
    h7.run({ cmd = "gh", args = clone, timeout = 600 }, function(cloned, ctx)
      if not ok(cloned) then
        return fail(record, ctx, "gh repo clone", why(cloned))
      end
      next(dir, ctx)
    end)
  end)
end

-- The trimmed stdout of a run that went well, else nil.
local function out(result): string?
  if not ok(result) then
    return nil
  end
  local text = string.gsub(string.gsub(result.stdout or "", "^%s+", ""), "%s+$", "")
  return if text ~= "" then text else nil
end

-- The branch to fix, as {branch, line}: `line` says where it came from,
-- for the issue's Debug details and the agent. In order: dispatch.base;
-- else, when this folder is a clone of the repo, its branch's upstream on
-- origin, if GitHub has it and it may be a base (`prompt.can_base`: for
-- hkfe/h7, not master or the frozen preview-iteration02), cross-checked
-- against the local HEAD (the work starts from origin/<b>, never from
-- unpushed commits); else the repo's default branch; else master.
local function find_base(repo: string, ctx, next)
  local configured = setting("base")
  if configured then
    return next({ branch = configured, line = "`" .. configured .. "`, from dispatch.base" }, ctx)
  end
  local function default(ctx)
    local args = { "api", "repos/" .. repo, "--jq", ".default_branch" }
    h7.run({ cmd = "gh", args = args }, function(found, ctx)
      local branch = out(found)
      if branch and not string.find(branch, "%s") then
        return next({ branch = branch, line = "`" .. branch .. "`, the repo's default branch" }, ctx)
      end
      next({ branch = "master", line = "`master` (the repo's default branch could not be read)" }, ctx)
    end)
  end
  h7.run({ cmd = "git", args = { "remote", "get-url", "origin" } }, function(remote, ctx)
    if not prompt.same_repo(out(remote), repo) then
      return default(ctx)
    end
    local upstream = { "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}" }
    h7.run({ cmd = "git", args = upstream }, function(tracked, ctx)
      -- Detached, or no upstream, or one on another remote.
      local branch = string.match(out(tracked) or "", "^origin/(%S+)$")
      -- A frozen or release branch is never the base (prompt.can_base).
      if not branch or not prompt.can_base(repo, branch) then
        return default(ctx)
      end
      local args = { "api", "repos/" .. repo .. "/branches/" .. branch, "--jq", ".name" }
      h7.run({ cmd = "gh", args = args }, function(found, ctx)
        if not ok(found) then
          return default(ctx)
        end
        local origin = "origin/" .. branch
        h7.run({ cmd = "git", args = { "rev-parse", "--short", "HEAD" } }, function(head, ctx)
          local count = { "rev-list", "--left-right", "--count", origin .. "...HEAD" }
          h7.run({ cmd = "git", args = count }, function(counted, ctx)
            h7.run({ cmd = "git", args = { "status", "--porcelain" } }, function(status, ctx)
              local behind, ahead = string.match(out(counted) or "", "^(%d+)%s+(%d+)$")
              behind, ahead = tonumber(behind), tonumber(ahead)
              local function commits(n: number): string
                return tostring(n) .. (if n == 1 then " commit" else " commits")
              end
              local parts = {}
              if ahead and ahead > 0 then
                table.insert(parts, commits(ahead) .. " ahead")
              end
              if behind and behind > 0 then
                table.insert(parts, commits(behind) .. " behind")
              end
              local dirty = out(status) ~= nil
              local state
              if not behind then
                state = "could not be compared with " .. origin
              elseif #parts == 0 then
                state = "matches " .. origin
              else
                state = "is " .. table.concat(parts, " and ") .. " of " .. origin
                  .. (if (ahead or 0) > 0 then " (unpushed)" else "")
              end
              if dirty then
                state ..= ", with uncommitted changes"
              end
              local line = string.format("`%s` from your checkout; HEAD `%s` %s", branch,
                out(head) or "?", state)
              if dirty or (ahead or 0) > 0 or not behind then
                line ..= "; the fix starts from " .. origin
              end
              next({ branch = branch, line = line }, ctx)
            end)
          end)
        end)
      end)
    end)
  end)
end

-- Files the issue, then starts its agent. `issue` is {repo, title (bare),
-- kind, body, base, check}.
local function post(record, issue, ctx)
  local args = { "issue", "create", "--repo", issue.repo, "--title", prompt.issue_title(issue.title),
    "--body-file", "-" }
  local function created(result, ctx, labelled: boolean)
    if not ok(result) then
      local text = (result.stderr or "") .. (result.error or "")
      if labelled and string.find(string.lower(text), "label", 1, true) then
        -- Only collaborators may label; the issue goes without.
        return h7.run({ cmd = "gh", args = args, input = issue.body, timeout = 120 }, function(again, ctx)
          created(again, ctx, false)
        end)
      end
      return fail(record, ctx, "gh issue create", why(result))
    end
    local url = nil
    for line in string.gmatch(result.stdout, "[^\n]+") do
      if string.find(line, "/issues/%d+") then
        url = line
      end
    end
    local n = url and tonumber(string.match(url, "/issues/(%d+)"))
    if not n then
      return fail(record, ctx, "gh issue create", "no issue URL in its output")
    end
    record.number = n
    record.url = url
    record.repo = issue.repo
    with_clone(record, issue, ctx, function(clone, ctx)
      start_agent(record, issue, clone, ctx)
    end)
  end
  local labelled = table.clone(args)
  table.insert(labelled, "--label")
  table.insert(labelled, "dispatch")
  h7.run({ cmd = "gh", args = labelled, input = issue.body, timeout = 120 }, function(result, ctx)
    created(result, ctx, true)
  end)
end

-- Lets go of a dispatch that was never filed.
local function drop(record)
  if filing[record.chat] == record then
    filing[record.chat] = nil
  end
  local i = table.find(dispatches, record)
  if i then
    table.remove(dispatches, i)
  end
end

-- A new dispatch for this chat, unless one is being filed. One whose
-- confirm line is up but unanswered gives way: the line takes every key
-- where it shows, so a new /dispatch means no window shows it any more
-- (it closed, or attached after the line went up).
local function begin(ctx, title: string)
  local key = chat_key(ctx)
  local current = filing[key]
  if current and not current.confirming then
    toast(ctx, "A dispatch from this chat is still being filed")
    return nil
  elseif current then
    drop(current)
  end
  local record = { chat = key, title = title, state = "filing", at = os.time() }
  filing[key] = record
  remember(record)
  return record
end

-- One line before anything goes public: Enter files `issue`, Esc (or the
-- window closing the popup) cancels and puts `again` back in the input.
local function confirm(record, issue, again: string, ctx)
  local key = "dispatch:" .. record.chat
  local line = {
    { text = " File ", fg = "t2" },
    { text = "\"" .. prompt.issue_title(issue.title) .. "\"", fg = "t1", bold = true },
    { text = " on " .. issue.repo .. "?  ", fg = "t2" },
    { text = "Enter", fg = "accent", bold = true },
    { text = " file · ", fg = "t3" },
    { text = "Esc", fg = "accent", bold = true },
    { text = " cancel ", fg = "t3" },
  }
  local width = 2
  for _, span in line do
    width += utf8.len(span.text) or #span.text
  end
  local answered = false
  record.confirming = true
  ctx.popup(key, { title = "dispatch", lines = { line }, width = width }, function(pressed, ctx)
    -- Answered, or a newer /dispatch from this chat took over.
    if answered or filing[record.chat] ~= record then
      return
    end
    if pressed == "enter" then
      answered = true
      record.confirming = nil
      ctx.close(key)
      post(record, issue, ctx)
    elseif pressed == "esc" or pressed == "close" then
      answered = true
      ctx.close(key)
      drop(record)
      toast(ctx, "Dispatch cancelled")
      pcall(ctx.action, "compose", again)
    end
  end)
end

-- The agent of a dispatch from this folder is done: one toast, with its
-- pull request or what went wrong.
h7.on("background_ended", function(event, ctx)
  if event.by ~= "dispatch" then
    return
  end
  local record = nil
  for _, r in dispatches do
    if r.session_id == event.session_id then
      record = r
    end
  end
  if not record or record.state ~= "running" then
    return
  end
  record.state = "checking"
  local repo = setting("repo", "hkfe/h7") :: string
  dispatch_prs(repo, prompt.branch(record.number), "url", " | .[0].url // \"\"", nil, ctx, function(found, ctx)
    local url = if ok(found) then string.match(found.stdout, "https://%S+") else nil
    if url then
      record.state = "done"
      record.pr = url
      return toast(ctx, "Dispatch #" .. record.number .. " done: " .. url)
    end
    local reason = if event.reason == "ended" then one_line(event.text, 120)
      elseif not ok(found) then "could not check its pull request: " .. why(found)
      else "no pull request was opened"
    record.state = "failed"
    record.error = scrub(reason)
    toast(ctx, "Dispatch #" .. record.number .. " failed: " .. record.error)
  end)
end)

-- A closed chat takes its recent events and its filing guard with it. A
-- `dormant` one is still listed and resumes on use, so it keeps them (its
-- dispatch's toast still comes to it).
h7.on("closed", function(_, ctx)
  if not ctx.session then
    return
  end
  recent[ctx.session:key()] = nil
  filing[chat_key(ctx)] = nil
end)

-- ---------------------------------------------------------------- cleanup

-- A path to compare: forward slashes, lower case, no trailing slash.
local function same_path(path: string): string
  local p = string.lower((string.gsub(path, "\\", "/")))
  return (string.gsub(p, "/+$", ""))
end

local function worktrees_dir(): string
  return h7.fs.join(h7.fs.join(h7.about().home, "dispatch"), "worktrees")
end

-- Runs `step(item, done)` for each item in turn, then `finished(ctx)`.
local function each(items, step, finished, ctx)
  local i = 0
  local function go(ctx)
    i += 1
    if i > #items then
      return finished(ctx)
    end
    step(items[i], ctx, go)
  end
  go(ctx)
end

-- The clones dispatch worktrees may come from: dispatch.clone, else this
-- folder when it is a clone of the repo; and the one under the H7 home.
local function with_clones(repo: string, ctx, next)
  local clones = {}
  local home = h7.fs.join(h7.fs.join(h7.about().home, "dispatch"), (string.gsub(repo, "/", "-")))
  local function add_home(ctx)
    if h7.fs.read(h7.fs.join(home, ".git")) or h7.fs.read(h7.fs.join(h7.fs.join(home, ".git"), "HEAD")) then
      table.insert(clones, home)
    end
    next(clones, ctx)
  end
  local configured = setting("clone")
  if configured then
    table.insert(clones, configured)
    return add_home(ctx)
  end
  h7.run({ cmd = "git", args = { "remote", "get-url", "origin" } }, function(remote, ctx)
    if not (ok(remote) and prompt.same_repo(remote.stdout, repo)) then
      return add_home(ctx)
    end
    h7.run({ cmd = "git", args = { "rev-parse", "--show-toplevel" } }, function(top, ctx)
      if ok(top) then
        table.insert(clones, (string.gsub(top.stdout, "%s+$", "")))
      end
      add_home(ctx)
    end)
  end)
end

-- The dispatch worktrees (<h7-home>/dispatch/worktrees/<n>) the clones
-- know, as issue numbers, lowest first. (Plugins cannot list a folder,
-- so `git worktree list` of each clone finds them.)
local function with_worktrees(repo: string, ctx, next)
  with_clones(repo, ctx, function(clones, ctx)
    local seen: { [number]: boolean } = {}
    local found = {}
    local under = same_path(worktrees_dir()) .. "/"
    each(clones, function(clone, ctx, done)
      h7.run({ cmd = "git", args = { "worktree", "list", "--porcelain" }, cwd = clone }, function(listed, ctx)
        for line in string.gmatch(if ok(listed) then listed.stdout else "", "[^\r\n]+") do
          local path = string.match(line, "^worktree (.+)$")
          if path then
            path = same_path(path)
            local n = string.sub(path, 1, #under) == under and tonumber(string.sub(path, #under + 1))
            if n and not seen[n] then
              seen[n] = true
              table.insert(found, n)
            end
          end
        end
        done(ctx)
      end)
    end, function(ctx)
      table.sort(found)
      next(found, ctx)
    end, ctx)
  end)
end

-- Folders someone still works in: a background session still running, a
-- thread of the user's own, or an agent's thread the user carries on in
-- (open in a window, or at work) after its run ended.
local function live_folders(): { [string]: boolean }
  local live = {}
  for _, s in h7.sessions() do
    local running = s.background and not s.background.ended
    local used = s.busy == true or s.waiting == true or (s.attached_clients or 0) > 0
    if s.cwd and (not s.background or running or used) then
      live[same_path(s.cwd)] = true
    end
  end
  return live
end

-- Checks one worktree and removes it when its pull request is merged or
-- closed, it has no uncommitted changes, no commits its pull request does
-- not have, and no one works in it. Calls
-- `done(ctx)` after adding to `result` {removed = {n}, kept = {{n, why}}}.
local function clean_one(repo: string, n: number, result, ctx, done)
  local path = h7.fs.join(worktrees_dir(), tostring(n))
  local branch = prompt.branch(n)
  local function keep(reason: string, ctx)
    table.insert(result.kept, { n = n, why = reason })
    done(ctx)
  end
  if live_folders()[same_path(path)] then
    return keep("agent still running", ctx)
  end
  -- Removes the worktree and its branch, from the clone that owns it.
  local function remove(ctx)
    h7.run({ cmd = "git", args = { "rev-parse", "--git-common-dir" }, cwd = path }, function(common, ctx)
      local dir = if ok(common) then string.gsub(common.stdout, "%s+$", "") else ""
      if dir == "" then
        return keep("not a git worktree: " .. why(common), ctx)
      end
      if not (string.match(dir, "^%a:") or string.match(dir, "^[/\\]")) then
        dir = h7.fs.join(path, dir)
      end
      local clone = if string.match(dir, "[/\\]%.git[/\\]?$") then h7.fs.parent(dir) or dir else dir
      local args = { "worktree", "remove", path }
      h7.run({ cmd = "git", args = args, cwd = clone }, function(removed, ctx)
        if not ok(removed) then
          return keep("git worktree remove failed: " .. why(removed), ctx)
        end
        table.insert(result.removed, n)
        h7.run({ cmd = "git", args = { "branch", "-D", branch }, cwd = clone }, function(_, ctx)
          h7.run({ cmd = "git", args = { "worktree", "prune" }, cwd = clone }, function(_, ctx)
            done(ctx)
          end)
        end)
      end)
    end)
  end
  -- This dispatch's only (`dispatch_prs`): `--head` matches the branch name in any fork.
  dispatch_prs(repo, branch, "state,headRefOid", "", path, ctx, function(found, ctx)
    if not ok(found) then
      return keep("could not read its pull request: " .. why(found), ctx)
    end
    local states = {}
    for state in string.gmatch(found.stdout, "\"state\"%s*:%s*\"(%u+)\"") do
      states[state] = true
    end
    if states.OPEN then
      return keep("pull request open", ctx)
    elseif not (states.MERGED or states.CLOSED) then
      return keep("no pull request yet", ctx)
    end
    -- The commits of the worktree and its branch that no pull request of
    -- the branch has: work never pushed, which removing them would lose.
    local unpushed = { "rev-list", "--count", "HEAD", "refs/heads/" .. branch, "--not" }
    for oid in string.gmatch(found.stdout, "\"headRefOid\"%s*:%s*\"(%x+)\"") do
      table.insert(unpushed, oid)
    end
    if #unpushed == 5 then
      return keep("its pull request has no head commit", ctx)
    end
    h7.run({ cmd = "git", args = { "status", "--porcelain" }, cwd = path }, function(status, ctx)
      if not ok(status) then
        return keep("git status failed: " .. why(status), ctx)
      elseif string.find(status.stdout, "%S") then
        return keep("uncommitted changes", ctx)
      end
      h7.run({ cmd = "git", args = unpushed, cwd = path }, function(counted, ctx)
        local count = if ok(counted) then tonumber(string.match(counted.stdout, "^%s*(%d+)%s*$")) else nil
        if count == nil then
          return keep("could not compare it with its pull request: " .. why(counted), ctx)
        elseif count > 0 then
          return keep(count .. (if count == 1 then " commit" else " commits") .. " not in its pull request", ctx)
        end
        remove(ctx)
      end)
    end)
  end)
end

-- One cleanup at a time: callers that come while it runs get its result
-- (unless it has been stuck for 15 minutes).
local cleaning: { any }? = nil
local cleaning_since = 0

-- Removes the worktrees (and branches) of finished dispatches; calls
-- `next(result, ctx)` with {removed = {n}, kept = {{n, why}}}.
local function cleanup(ctx, next)
  if cleaning and os.time() - cleaning_since < 900 then
    table.insert(cleaning, next)
    return
  end
  local waiting = { next }
  cleaning = waiting
  cleaning_since = os.time()
  local repo = setting("repo", "hkfe/h7") :: string
  local result = { removed = {}, kept = {} }
  with_worktrees(repo, ctx, function(numbers, ctx)
    each(numbers, function(n, ctx, done)
      clean_one(repo, n, result, ctx, done)
    end, function(ctx)
      cleaning = nil
      for _, call in waiting do
        call(result, ctx)
      end
    end, ctx)
  end)
end

-- `removed #12; kept #13 (pull request open)`; only the kept ones that
-- need a look when `all` is false.
local function cleaned(result, all: boolean): string?
  local parts = {}
  if #result.removed > 0 then
    local list = {}
    for _, n in result.removed do
      table.insert(list, "#" .. n)
    end
    table.insert(parts, "removed " .. table.concat(list, ", "))
  end
  local kept = {}
  for _, k in result.kept do
    local plain = k.why == "pull request open" or k.why == "no pull request yet" or k.why == "agent still running"
    if all or not plain then
      table.insert(kept, string.format("#%d (%s)", k.n, k.why))
    end
  end
  if #kept > 0 then
    table.insert(parts, "kept " .. table.concat(kept, ", "))
  end
  return if #parts > 0 then table.concat(parts, "; ") else nil
end

-- At load, once the user already let the plugin run gh and git (it never
-- asks from here): clean up in the background, quietly.
do
  local allowed = h7.config("plugins.allowed.dispatch")
  local may = { git = false, gh = false }
  if type(allowed) == "table" then
    for _, p in allowed do
      if p == "run:git" then
        may.git = true
      elseif p == "run:gh" then
        may.gh = true
      end
    end
  end
  if may.git and may.gh then
    if not pcall(cleanup, {}, function() end) then
      cleaning = nil
    end
  end
end

-- ---------------------------------------------------------------- the command

local function status(ctx, cleanup_line: string?)
  local after = if cleanup_line then "\nCleanup: " .. cleanup_line else ""
  if #dispatches == 0 then
    return ctx.notify("No dispatches from this folder since H7 started." .. after)
  end
  local live = {}
  for _, s in h7.sessions() do
    live[s.session_id] = s
  end
  local lines = { "Recent dispatches:" }
  for i = #dispatches, 1, -1 do
    local r = dispatches[i]
    local what = r.state
    if r.state == "running" then
      local s = live[r.session_id or ""]
      local b = s and s.background
      if b then
        what = string.format("running, %d tools%s", b.tools or 0,
          if b.action then ", " .. one_line(b.action, 50) else "")
      end
    elseif r.state == "done" then
      what = "done: " .. tostring(r.pr)
    elseif r.state == "failed" then
      what = "failed: " .. tostring(r.error)
    end
    local number = if r.number then "#" .. r.number else "#?"
    table.insert(lines, string.format("  %s %s: %s", number, one_line(r.title, 50), what))
  end
  ctx.notify(table.concat(lines, "\n") .. after)
end

local function edit(text: string, again: string, ctx)
  local title, body = string.match(text, "^%s*([^\n]+)\n(.*)$")
  title = title and string.gsub(title, "%s+$", "")
  body = body and string.gsub(string.gsub(body, "^%s+", ""), "%s+$", "")
  if not title or title == "" or not body or body == "" then
    return ctx.notify("dispatch edit: the first line is the title, then the body", "warn")
  end
  -- What the user wrote goes out as they wrote it, scrubbed once more.
  local clean = scrub(title, body)
  local record = begin(ctx, clean)
  if not record then
    return
  end
  local repo = setting("repo", "hkfe/h7") :: string
  find_base(repo, ctx, function(base, ctx)
    confirm(record, {
      repo = repo,
      title = clean,
      kind = "fix",
      body = prompt.branded(scrub(body, title)),
      base = base.branch,
      check = scrub(base.line),
    }, again, ctx)
  end)
end

h7.command("dispatch", "Report a problem: files an issue and has an agent fix it", function(args, ctx)
  local message = string.gsub(args or "", "^%s+", "")
  message = string.gsub(message, "%s+$", "")
  if message == "" then
    return ctx.notify("usage: /dispatch <what went wrong> · /dispatch status · /dispatch clean", "warn")
  end
  if message == "status" then
    return cleanup(ctx, function(result, ctx)
      status(ctx, cleaned(result, false))
    end)
  end
  if message == "clean" then
    return cleanup(ctx, function(result, ctx)
      toast(ctx, "Dispatch cleanup: " .. (cleaned(result, true) or "no worktrees to clean"))
    end)
  end
  local rest = string.match(message, "^edit%s*\n(.*)$")
  if rest then
    return edit(rest, "/dispatch " .. message, ctx)
  end
  local raw = details(ctx)
  local clean = scrub(message, raw)
  local record = begin(ctx, one_line(clean, 70))
  if not record then
    return
  end
  local repo = setting("repo", "hkfe/h7") :: string
  -- The model sees the details without the base; the issue gets both.
  local info = scrub(raw, message)
  local model = setting("model", "haiku")
  -- If the request is refused, the chat must not stay "being filed".
  local ok, err = pcall(h7.complete, { model = model, prompt = prompt.summary(clean, info), max_tokens = 300 }, function(answer, ctx)
    local title, summary, kind = prompt.parse(answer.text)
    title = scrub(title or one_line(clean, 70), message, raw)
    if summary then
      summary = scrub(summary, message, raw)
    else
      summary = "(no summary: " .. scrub(answer.error or "the model gave none") .. ")"
    end
    record.title = title
    find_base(repo, ctx, function(base, ctx)
      local check = scrub(base.line, message, raw)
      local full = scrub(details(ctx, check), message)
      local issue = { repo = repo, title = title, kind = kind, body = prompt.body(clean, summary, full),
        base = base.branch, check = check }
      confirm(record, issue, "/dispatch " .. message, ctx)
    end)
  end)
  if not ok then
    drop(record)
    error(err, 0)
  end
end)
