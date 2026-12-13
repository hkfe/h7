-- @review/verdict: the review prompt and the reading of a reviewer's reply. Pure functions, no
-- host calls, so other plugins (fanout) can use them as a library.

local M = {}

M.DEFAULT_INSTRUCTIONS = table.concat({
    "Look for correctness first: bugs, broken edge cases, races, security problems and missing error handling.",
    "Then tests: is the change tested, and do the tests check what matters?",
    "Then clarity and style, only where it really hurts.",
    "Report real problems only, most important first. Do not praise, do not restate the change.",
}, " ")

-- What the reviewer is told about the shape of its reply. No line of it starts with a finding or
-- a verdict, so a reply that only echoes the prompt has neither.
M.FORMAT = table.concat({
    "Write each finding on its own line as `path:line: what is wrong and how to fix it`",
    "(the path relative to the repository root).",
    "End your reply with one line that is exactly `VERDICT: APPROVE` (nothing left to fix) or",
    "`VERDICT: CHANGES` (something must change).",
}, "\n")

-- How to answer over AgentTunnel. The final text of the turn is the answer (H7's auto-reply), so
-- the agent need not call h7_reply, which would ask the user for an approval in a session they
-- are not looking at.
M.REPLY = table.concat({
    "Your final answer is your reply to this message: no need to call h7_reply. If you do call it,",
    "you may add data = { verdict = \"approve\" or \"changes\", findings = { \"path:line: text\", ... } }.",
}, "\n")

-- The text sent to the reviewer. `opts`: `range` (what the diff covers, for the reviewer's own
-- git calls), `diff`, `untracked` (paths), `instructions`, `focus` (the user's note), `round`,
-- `answer` (what the author said about its fixes).
function M.prompt(opts): string
    local parts = {}
    if (opts.round or 1) > 1 then
        table.insert(parts, string.format(
            "Round %d: the author worked on your findings. Review the change again as it is now; it covers %s.",
            opts.round,
            opts.range
        ))
    else
        table.insert(parts, string.format(
            "Review this change. It covers %s, in the folder you are in; you may read files and run git to see more.",
            opts.range
        ))
    end
    table.insert(parts, opts.instructions or M.DEFAULT_INSTRUCTIONS)
    table.insert(parts, M.FORMAT)
    table.insert(parts, M.REPLY)
    if opts.answer and opts.answer ~= "" then
        -- Fenced, so findings it quotes are never read back as the reviewer's own.
        local said = string.gsub(string.sub(opts.answer, 1, 4000), "```", "'''")
        table.insert(parts, "What the author said about its fixes:\n```text\n" .. said .. "\n```")
    end
    local diff = opts.diff or ""
    table.insert(parts, "```diff\n" .. diff .. (if string.sub(diff, -1) == "\n" then "" else "\n") .. "```")
    if opts.untracked and #opts.untracked > 0 then
        table.insert(parts, "New files not shown in the diff (read them): " .. table.concat(opts.untracked, ", "))
    end
    if opts.focus and opts.focus ~= "" then
        table.insert(parts, "Focus from the user: " .. opts.focus)
    end
    return table.concat(parts, "\n\n")
end

local VERDICTS = { approve = "approve", approved = "approve", changes = "changes", reject = "changes" }

-- Reads a reply: `{ verdict = "approve" | "changes" | nil, findings = { { path, line, text } },
-- summary }`. The verdict is the last `VERDICT: X` line, findings are `path:line: text` lines
-- (a leading `-` or `*` is allowed); lines inside ``` fences are skipped. `data`, when the
-- reviewer answered with structured data, wins.
function M.parse(text: string?, data: any?)
    text = text or ""
    local verdict, findings, fenced = nil, {}, false
    for _, raw in string.split(text, "\n") do
        local line = string.gsub(raw, "\r$", "")
        if string.match(line, "^%s*```") then
            fenced = not fenced
        elseif not fenced then
            local v = string.match(line, "^%s*%**VERDICT%**:%s*%**(%a+)%**%s*%.?%s*$")
            if v and VERDICTS[string.lower(v)] then
                verdict = VERDICTS[string.lower(v)]
            else
                local path, number, what = string.match(line, "^%s*[-*]?%s*`?([%w%._/\\%-]+)`?:(%d+):%s*(.+)$")
                if path and string.find(path, "[%a]") then
                    table.insert(findings, { path = path, line = tonumber(number), text = what })
                end
            end
        end
    end
    if type(data) == "table" then
        if type(data.verdict) == "string" and VERDICTS[string.lower(data.verdict)] then
            verdict = VERDICTS[string.lower(data.verdict)]
        end
        if type(data.findings) == "table" and #data.findings > 0 then
            local list = {}
            for _, f in data.findings do
                if type(f) == "string" then
                    local path, number, what = string.match(f, "^([^:]+):(%d+):%s*(.+)$")
                    table.insert(list, if path then { path = path, line = tonumber(number), text = what } else { text = f })
                elseif type(f) == "table" then
                    table.insert(list, { path = f.path or f.file, line = tonumber(f.line), text = tostring(f.text or f.message or "") })
                end
            end
            findings = list
        end
    end
    return { verdict = verdict, findings = findings }
end

-- `path:line: text` (or just the text) for one finding.
function M.line(f): string
    if f.path and f.line then
        return string.format("%s:%d: %s", f.path, f.line, f.text)
    elseif f.path then
        return f.path .. ": " .. f.text
    end
    return f.text
end

-- The message the author session gets with the findings.
function M.handback(result, reply: string, round: number, last: boolean): string
    local lines = {
        string.format(
            "Review round %d: the reviewer asks for changes. Fix what is right, say briefly why you skip anything you disagree with, and keep the fixes small.%s",
            round,
            if last
                then ""
                else " End with a short note of what you fixed and what you skipped; your final answer is the reply to this message (no need to call h7_reply), and the change is then reviewed again."
        ),
        "",
    }
    if #result.findings > 0 then
        for _, f in result.findings do
            table.insert(lines, "- " .. M.line(f))
        end
    else
        table.insert(lines, reply)
    end
    return table.concat(lines, "\n")
end

return M
