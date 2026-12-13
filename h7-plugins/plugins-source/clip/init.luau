-- clip: /copy puts the last answer, one of its code blocks or the last tool output on the
-- clipboard, the same for every backend.

local HISTORY = 400 -- recent events searched for the last answer
local CLIP_MAX = 1024 * 1024 -- h7 takes at most 1 MiB of clipboard text

h7.setting("key", {
    type = "string",
    default = "",
    description = "A key for /copy, e.g. ctrl+y (\"\" = none); read when the plugin loads",
})

local key = h7.settings.get("key")
if type(key) == "string" and key ~= "" then
    local ok, e = pcall(h7.key, key, "copy")
    if not ok then
        h7.log.warn("cannot bind " .. key .. ": " .. tostring(if type(e) == "table" then e.message else e))
    end
end

----------------------------------------------------------------------------------------------
-- What there is to copy

type Turn = { answer: string, tool: string? }

-- The session's last answer (the agent's text since the last message you sent) and the last
-- tool output, from its recent events.
local function last_turn(session: string): Turn
    local info = h7.sessions.get(session)
    local from = math.max(0, (info.last_seq or 0) - HISTORY)
    local entries = h7.sessions.history(session, from, HISTORY + 1)
    local texts = {}
    local tool = nil
    for i = #entries, 1, -1 do
        local event = entries[i].event
        if event.type == "user_message" and #texts > 0 then
            break
        elseif event.type == "assistant_text" and not event.partial and type(event.text) == "string" then
            table.insert(texts, 1, event.text)
        elseif event.type == "tool_result" and tool == nil then
            local output = event.output
            if type(output) == "string" then
                tool = output
            elseif output ~= nil then
                tool = h7.json.encode(output)
            end
        end
    end
    return { answer = table.concat(texts, "\n\n"), tool = tool }
end

export type Block = { lang: string, code: string }

-- The fenced code blocks of a Markdown text, in order.
local function code_blocks(text: string): { Block }
    local blocks = {}
    local open: { fence: string, lang: string, lines: { string } }? = nil
    for line in string.gmatch(text .. "\n", "([^\n]*)\n") do
        line = string.gsub(line, "\r$", "")
        if open then
            local closing = string.match(line, "^%s*([`~]+)%s*$")
            if closing and string.sub(closing, 1, 1) == string.sub(open.fence, 1, 1) and #closing >= #open.fence then
                table.insert(blocks, { lang = open.lang, code = table.concat(open.lines, "\n") })
                open = nil
            else
                table.insert(open.lines, line)
            end
        else
            local fence, info = string.match(line, "^%s*(```+)%s*([^`]*)$")
            if fence == nil then
                fence, info = string.match(line, "^%s*(~~~+)%s*(.*)$")
            end
            if fence then
                open = { fence = fence, lang = string.match(info or "", "^(%S*)") or "", lines = {} }
            end
        end
    end
    if open and #open.lines > 0 then
        -- An answer cut off inside a block: keep what there is.
        table.insert(blocks, { lang = open.lang, code = table.concat(open.lines, "\n") })
    end
    return blocks
end

----------------------------------------------------------------------------------------------
-- Copying

local function describe(text: string): string
    local lines = 1
    for _ in string.gmatch(text, "\n") do
        lines += 1
    end
    local size = if #text < 1024 then tostring(#text) .. " bytes" else string.format("%.1f KiB", #text / 1024)
    return tostring(lines) .. (if lines == 1 then " line, " else " lines, ") .. size
end

local REASONS = {
    unsupported = "this desktop has no clipboard tool h7 can use",
    no_window = "no window or desktop can take it (over SSH or headless?)",
    rate_limited = "too many copies just now; try again in a minute",
    timeout = "the window did not answer in time",
    failed = "the clipboard refused it",
}

local function copy(ctx: any, text: string, what: string)
    if #text > CLIP_MAX then
        ctx.notice("copy: " .. what .. " is larger than 1 MiB; nothing copied", "warn")
        return
    end
    if h7.os == nil or h7.os.clipboard == nil then
        ctx.notice("copy: this h7 has no clipboard bridge (h7.os); update h7", "error")
        return
    end
    local ok, result = pcall(h7.os.clipboard.set, text)
    if not ok then
        ctx.notice("copy: " .. tostring(if type(result) == "table" then result.message else result), "error")
    elseif result.ok then
        ctx.notice("copied " .. what .. " (" .. describe(text) .. ")")
    else
        ctx.notice("copy: " .. (REASONS[result.reason] or tostring(result.reason)), "warn")
    end
end

local function preview(block: Block): string
    local first = string.match(block.code, "^%s*([^\n]*)") or ""
    if #first > 60 then
        first = string.sub(first, 1, 57) .. "..."
    end
    return first
end

local USAGE = "usage: /copy [code [n] | tool]"

h7.command("copy", {
    description = "Copy the last answer (code [n]: a code block, tool: the last tool output)",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = "code [n] or tool",
            complete = function(prefix)
                local out = {}
                for _, word in { "code", "tool" } do
                    if string.sub(word, 1, #prefix) == prefix then
                        table.insert(out, word)
                    end
                end
                return out
            end,
        },
    },
}, function(args, ctx)
    if ctx.session == nil then
        ctx.notice("copy: no session in this window", "warn")
        return
    end
    local line = if type(args) == "table" and type(args.args) == "string" then args.args else ""
    local word, rest = string.match(line, "^%s*(%S*)%s*(.-)%s*$")
    local turn = last_turn(ctx.session)

    if word == "" then
        if turn.answer == "" then
            ctx.notice("copy: no answer yet in this session", "warn")
            return
        end
        copy(ctx, turn.answer, "the last answer")
    elseif word == "tool" then
        if turn.tool == nil or turn.tool == "" then
            ctx.notice("copy: no tool output in the last turns", "warn")
            return
        end
        copy(ctx, turn.tool, "the last tool output")
    elseif word == "code" then
        local blocks = code_blocks(turn.answer)
        if #blocks == 0 then
            ctx.notice("copy: the last answer has no code block", "warn")
            return
        end
        if rest ~= "" then
            local n = tonumber(rest)
            if n == nil or n ~= math.floor(n) or n < 1 or n > #blocks then
                ctx.notice("copy: the last answer has " .. tostring(#blocks) .. " code block" .. (if #blocks == 1 then "" else "s") .. "; give 1 to " .. tostring(#blocks), "warn")
                return
            end
            copy(ctx, blocks[n].code, "code block " .. tostring(n))
            return
        end
        if #blocks == 1 or ctx.client == nil then
            local n = #blocks
            copy(ctx, blocks[n].code, if #blocks == 1 then "the code block" else "the last code block")
            return
        end
        local items = {}
        for i, block in blocks do
            table.insert(items, {
                label = tostring(i) .. ". " .. preview(block),
                hint = (if block.lang ~= "" then block.lang .. " · " else "") .. describe(block.code),
                value = i,
            })
        end
        h7.ui.pick({
            id = "copy-code",
            title = "Copy which code block?",
            client = ctx.client,
            items = items,
            on_pick = function(n, pctx)
                local block = blocks[tonumber(n) or 0]
                if block then
                    copy(pctx, block.code, "code block " .. tostring(n))
                end
            end,
        })
    else
        ctx.notice("copy: " .. USAGE, "warn")
    end
end)
