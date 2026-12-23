--! permissions: history
-- /search <words>: every Claude chat on this computer, in any folder,
-- searched by its words. Each hit shows where the words are, the chat's
-- folder and when; enter opens that chat.
--
-- The first /search asks whether this plugin may read your chats, then
-- builds a full-text index of them in H7's home (<h7-home>/index). After
-- that it keeps the index up to date in the background, a little at a
-- time; nothing is sent anywhere.
--
--   /search <words>   all words must match, the last as a prefix
--   /search purge     delete the index and stop keeping it
--
--   enter  open the chat
--   esc    close
--
-- config.toml:
--   [plugins.search]
--   every_s = 300     # how often the index catches up, in seconds
--
-- H7 installs this file as <h7-home>/scripts/search/init.luau; edit or
-- remove it there.

local M = {}

local LIMIT = 100
local DEFAULT_EVERY_S = 300
local MIN_EVERY_S = 30

local COLUMNS = {
  { key = "text", min = 20, flex = true },
  { key = "where", min = 8, max = 20, drop = 1 },
  { key = "time", kind = "ago", align = "right", min = 3 },
}
local HINTS = { { "↑↓", "move" }, { "enter", "open" }, { "esc", "close" } }

-- One history call at a time: `busy` while one runs; what waits runs next.
local busy = false
local queued: { () -> () } = {}
-- Whether the index is kept: once the user allowed it (kept across restarts).
local keeping = h7.store.get("keeping") == true
local catching_up = false
local timer = nil

local function folder(path: string?): string
  if not path or path == "" then
    return ""
  end
  return string.match(path, "([^/\\]+)[/\\]*$") or path
end

-- Runs `fn` in window `window` (the one that asked), else in `ctx`.
local function to(window: number?, ctx, fn: (ctx: any) -> ())
  if window then
    h7.window(window, fn)
  elseif ctx then
    fn(ctx)
  end
end

-- Runs `job(done)` when no other history call is under way; `done` must
-- be called once its callback came.
local function exclusive(job: (done: () -> ()) -> ())
  if busy then
    table.insert(queued, function()
      exclusive(job)
    end)
    return
  end
  busy = true
  local function finish()
    busy = false
    local next_job = table.remove(queued, 1)
    if next_job then
      next_job()
    end
  end
  -- A call refused at once (no chats here) frees the slot.
  local ok, err = pcall(job, finish)
  if not ok then
    finish()
    error(err, 0)
  end
end

-- The snippet's [matched] words as accent spans.
function M.spans(snippet: string)
  local spans = {}
  local at = 1
  while at <= #snippet do
    local open = string.find(snippet, "[", at, true)
    local close = open and string.find(snippet, "]", open + 1, true)
    if not open or not close then
      table.insert(spans, { text = string.sub(snippet, at), fg = "t2" })
      break
    end
    if open > at then
      table.insert(spans, { text = string.sub(snippet, at, open - 1), fg = "t2" })
    end
    table.insert(spans, { text = string.sub(snippet, open + 1, close - 1), fg = "accent", bold = true })
    at = close + 1
  end
  -- One line: newlines and tabs as spaces.
  for _, span in spans do
    span.text = string.gsub(span.text, "%s+", " ")
  end
  return spans
end

local function every_ms(): number
  local s = tonumber(h7.config("plugins.search.every_s")) or DEFAULT_EVERY_S
  return math.max(s, MIN_EVERY_S) * 1000
end

-- Brings the index up to date, a batch at a time, then calls `after`
-- with the last progress (or an error text).
local function catch_up(after: ((err: string?, ctx: any) -> ())?)
  exclusive(function(done)
    local function step()
      h7.history.index(function(progress, ctx)
        if progress.error then
          done()
          if after then
            after(progress.error, ctx)
          end
          return
        end
        if not keeping then
          keeping = true
          h7.store.set("keeping", true)
        end
        if progress.done then
          done()
          if after then
            after(nil, ctx)
          end
          return
        end
        step()
      end)
    end
    step()
  end)
end

local function keep_up()
  if timer or not keeping then
    return
  end
  timer = h7.every(every_ms(), function()
    if catching_up or not keeping then
      return
    end
    catching_up = true
    catch_up(function()
      catching_up = false
    end)
  end)
end

local function stop_keeping()
  keeping = false
  h7.store.delete("keeping")
  if timer then
    timer:cancel()
    timer = nil
  end
end

local function show(window: number?, ctx, query: string, hits)
  local rows = {}
  for i, hit in hits do
    table.insert(rows, {
      id = tostring(i) .. ":" .. hit.chat_id,
      glyph = { text = if hit.role == "user" then "›" else "·", fg = if hit.role == "user" then "accent" else "t3" },
      cells = {
        text = M.spans(hit.snippet),
        where = { { text = folder(hit.cwd), fg = "t3" } },
        time = if hit.at_ms then { ago_ms = hit.at_ms } else nil,
      },
    })
  end
  local function draw(ctx)
    ctx.list("search", {
      title = "search · " .. query,
      columns = COLUMNS,
      rows = rows,
      keys = HINTS,
      right = #rows .. (if #rows == 1 then " hit" else " hits"),
      empty = "nothing matches",
    }, function(key, ctx)
      if key == "esc" or key == "q" then
        ctx.close("search")
      elseif key == "enter" and ctx.row then
        local chat = string.match(ctx.row, "^%d+:(.+)$")
        if chat then
          ctx.close("search")
          ctx.action("open_chat", chat)
        end
      end
    end)
  end
  to(window, ctx, draw)
end

local function search(window: number?, query: string)
  exclusive(function(done)
    h7.history.search(query, { limit = LIMIT }, function(hits, ctx)
      done()
      if hits.error then
        to(window, ctx, function(c)
          c.notify("search: " .. hits.error, "warn")
        end)
        return
      end
      show(window, ctx, query, hits)
    end)
  end)
end

h7.command("search", "Find any Claude chat by its words: /search <words>, /search purge", function(args, ctx)
  local query = string.match(args or "", "^%s*(.-)%s*$") or ""
  local window = ctx.window
  if query == "" then
    ctx.notify("search: /search <words>, or /search purge", "warn")
    return
  end
  if query == "purge" then
    stop_keeping()
    exclusive(function(done)
      h7.history.purge(function(result, rctx)
        done()
        to(window, rctx, function(c)
          if result.ok then
            c.notify("search index deleted")
          else
            c.notify("search: " .. tostring(result.error), "warn")
          end
        end)
      end)
    end)
    return
  end
  -- The first time, the index is built first (and the user asked).
  if not keeping then
    ctx.notify("search: reading your chats into the index, the first time takes a moment")
  end
  catch_up(function(err, cctx)
    if err then
      to(window, cctx, function(c)
        c.notify("search: " .. err, "warn")
      end)
      return
    end
    keep_up()
    search(window, query)
  end)
end)

-- Kept from an earlier run: carry on in the background. The index call
-- is gone until M8.9 removes this plugin, so skip it rather than error
-- on every start.
if keeping and h7.history.index ~= nil then
  h7.after(5000, function()
    catch_up(nil)
    keep_up()
  end)
end

return M
