-- dispatch/text: reading the issue argument, the prompts, the reading of a reviewer's reply and
-- the pull request body. Pure functions, no host calls.

local M = {}

M.MAX_ROUNDS = 3

-- The two lines both the issue and the pull request start with: where they come from.
-- `version`: H7's version, if known.
function M.header(d, version: string?): { string }
    local v = if type(version) == "string" and version ~= "" then " v" .. version else ""
    return {
        string.format("> Sent from H7%s · /dispatch", v),
        string.format("From Internal Dispatch (#%s)", tostring(d.id)),
    }
end

local function trim(s: string): string
    return (string.gsub(string.gsub(s, "^%s+", ""), "%s+$", ""))
end
M.trim = trim

-- At most `n` bytes of `s`, on a character boundary, with `…` when cut.
local function cut(s: string, n: number): string
    if #s <= n then
        return s
    end
    local i = n
    -- Back off continuation bytes (0x80-0xBF) so a character is never split.
    while i > 0 do
        local b = string.byte(s, i + 1)
        if b == nil or b < 0x80 or b >= 0xC0 then
            break
        end
        i -= 1
    end
    return string.sub(s, 1, i) .. "…"
end
M.cut = cut

-- Fenced text: ``` inside becomes ''' so the fence can't be closed early, and nothing inside is
-- ever read back as a verdict or a finding.
local function fence(s: string, lang: string?): string
    local body = string.gsub(s, "```", "'''")
    if string.sub(body, -1) ~= "\n" then
        body ..= "\n"
    end
    return "```" .. (lang or "text") .. "\n" .. body .. "```"
end
M.fence = fence

-- What `/dispatch <issue>` was given: `{ kind = "github", number, url? }` for `#12`, `12` or a
-- GitHub issue URL, else `{ kind = "text", title, body }`.
function M.parse_issue(raw: string)
    local text = trim(raw or "")
    if text == "" then
        return nil
    end
    local n = string.match(text, "^#?(%d+)$")
    if n then
        return { kind = "github", number = tonumber(n) }
    end
    local owner, name, num = string.match(text, "^https?://github%.com/([%w%-%._]+)/([%w%-%._]+)/issues/(%d+)/?$")
    if owner then
        return { kind = "github", number = tonumber(num), url = text, repo = owner .. "/" .. name }
    end
    local first = string.match(text, "^([^\r\n]*)") or text
    return { kind = "text", title = cut(trim(first), 72), body = text }
end

-- `fix-the-crash` from a title: lower case a-z and 0-9 words joined by `-`, at most 32 chars.
function M.slug(title: string?): string
    local s = string.lower(title or "")
    s = string.gsub(s, "[^a-z0-9]+", "-")
    s = string.gsub(s, "^%-+", "")
    s = string.sub(s, 1, 32)
    s = string.gsub(s, "%-+$", "")
    return if s == "" then "issue" else s
end

-- `#12 Crash on start` or the free text's first line.
function M.issue_label(d): string
    if d.issue_number then
        return string.format("#%d %s", d.issue_number, d.title or "")
    end
    return d.title or ""
end

local function issue_block(d): string
    local lines = {}
    if d.issue_number then
        table.insert(lines, string.format("GitHub issue #%d: %s", d.issue_number, d.title or ""))
        if d.issue_url then
            table.insert(lines, d.issue_url)
        end
    end
    local body = d.issue_body or ""
    if body ~= "" then
        table.insert(lines, body)
    end
    return table.concat(lines, "\n")
end

local REPLY = "Your final answer is your reply to this message: no need to call h7_reply."

function M.fixer_prompt(d): string
    return table.concat({
        string.format(
            "You are the fixer of dispatch %s in H7. This folder is a fresh git worktree of the repository, on branch %s made from %s. It is yours alone; the repository's own instructions (CLAUDE.md, AGENTS.md) apply.",
            d.id,
            d.branch,
            d.base
        ),
        "Fix the issue below:",
        "1. Investigate first: find the cause in the code before you change anything.",
        "2. Fix it with the smallest change that solves it fully.",
        "3. Add or update tests that fail without the fix, and run the relevant tests.",
        "4. Commit your work on this branch with a clear message. Do not push and do not open a pull request: H7 does that after a review.",
        "When you are done, end with a short summary of the cause, the fix and the tests. " .. REPLY
            .. " A reviewer session then reviews the change, and its findings may come back to you.",
        "",
        "The issue:",
        fence(issue_block(d)),
    }, "\n")
end

-- The first ask of the fixer for a dispatch from a plain report: write it up as an issue. No
-- line of the instructions starts with `TITLE:`, `LABELS:` or `BODY:`; the report comes last,
-- as the user wrote it.
function M.triage_prompt(d, labels: { string }): string
    return table.concat({
        string.format(
            "You are the fixer of dispatch %s in H7. This folder is a fresh git worktree of the repository, on branch %s made from %s; the repository's own instructions (CLAUDE.md, AGENTS.md) apply.",
            d.id,
            d.branch,
            d.base
        ),
        "First, triage: the user reported the problem below in their own words. Read the code to understand it, then write it up as a GitHub issue. Do not change any file yet: the fix comes in the next message.",
        "The issue needs a clear title and a body with what is wrong, the steps or context, the expected and the actual behaviour, and the likely area or files.",
        "Answer in this form: a line that starts with `TITLE:` and the title; a line that starts with `LABELS:` and a comma-separated list chosen only from the labels below (or nothing);",
        "then a line that starts with `BODY:`, and the body in Markdown on the lines after it. H7 adds the user's own words to the body itself.",
        "Labels of the repository: " .. (if #labels > 0 then table.concat(labels, ", ") else "(none)"),
        REPLY,
        "",
        "The report:",
        d.report or "",
    }, "\n")
end

-- `{ title?, body?, labels }` from the fixer's triage answer: the last `TITLE:` and `LABELS:`
-- lines, and everything after the last `BODY:` line, outside ``` fences for the first two.
-- `data` (an h7_reply with structured data) wins.
function M.parse_triage(text: string?, data: any?)
    local out = { labels = {} }
    local lines = string.split(text or "", "\n")
    local fenced, body_at, labels = false, nil, nil
    for i, raw in lines do
        local line = string.gsub(raw, "\r$", "")
        if string.match(line, "^%s*```") then
            fenced = not fenced
        elseif not fenced then
            local t = string.match(line, "^%s*%**TITLE%**:%s*(.-)%s*$")
            local l = string.match(line, "^%s*%**LABELS%**:%s*(.-)%s*$")
            local b = string.match(line, "^%s*%**BODY%**:%s*(.-)%s*$")
            if t and t ~= "" then
                out.title = t
            elseif l then
                labels = l
            elseif b then
                body_at = i
                out.body = b
            end
        end
    end
    if body_at then
        local rest = { out.body }
        for i = body_at + 1, #lines do
            table.insert(rest, (string.gsub(lines[i], "\r$", "")))
        end
        out.body = trim(table.concat(rest, "\n"))
    end
    local function add_labels(list)
        for _, x in list do
            local name = trim(string.gsub(tostring(x), "`", ""))
            if name ~= "" then
                table.insert(out.labels, name)
            end
        end
    end
    if labels then
        add_labels(string.split(labels, ","))
    end
    if type(data) == "table" then
        if type(data.title) == "string" and trim(data.title) ~= "" then
            out.title = trim(data.title)
        end
        if type(data.body) == "string" and trim(data.body) ~= "" then
            out.body = trim(data.body)
        end
        if type(data.labels) == "table" then
            out.labels = {}
            add_labels(data.labels)
        end
    end
    if out.body == "" then
        out.body = nil
    end
    return out
end

-- The "Debug info" section that ends a filed issue. `info`: `{ version, os, arch, backend,
-- model, mode, session, git, gh }`, each a string or nil (shown as unknown). No user names,
-- host names, paths or emails: the repository may be public.
function M.debug_info(info): { string }
    local function v(x)
        x = if type(x) == "string" then trim((string.gsub(x, "[\r\n]+", " "))) else ""
        return if x ~= "" then x else "unknown"
    end
    return {
        "## Debug info",
        "",
        "- h7 version: " .. v(info.version),
        "- os / arch: " .. v(info.os) .. " / " .. v(info.arch),
        "- backend: " .. v(info.backend),
        "- model: " .. v(info.model),
        "- permission mode: " .. v(info.mode),
        "- session: " .. v(info.session),
        "- git: " .. v(info.git),
        "- gh: " .. v(info.gh),
    }
end

-- The body of the issue a dispatch files: where it comes from, the triage, the user's words
-- verbatim, then the debug info. `info`: as `debug_info` takes it.
function M.issue_body(d, triaged: string?, report: string, info): string
    local lines = M.header(d, info and info.version)
    table.insert(lines, "")
    local t = trim(triaged or "")
    if t ~= "" then
        table.insert(lines, t)
        table.insert(lines, "")
    end
    table.insert(lines, "Reported:")
    table.insert(lines, "")
    table.insert(lines, trim(report))
    table.insert(lines, "")
    for _, l in M.debug_info(info or {}) do
        table.insert(lines, l)
    end
    table.insert(lines, "")
    table.insert(lines, "_Filed with the /dispatch plugin._")
    return table.concat(lines, "\n")
end

function M.resume_prompt(d): string
    return string.format(
        "H7 restarted while you worked on dispatch %s. If the fix is complete and committed on branch %s, reply with your summary of the cause, the fix and the tests; otherwise finish it first. %s",
        d.id,
        d.branch,
        REPLY
    )
end

M.REVIEW_INSTRUCTIONS = table.concat({
    "Look for correctness first: does the change fix the issue, and does it break anything (edge cases, races, security, error handling)?",
    "Then tests: is the fix tested, and do the tests check what matters?",
    "Then clarity and style, only where it really hurts.",
    "Report real problems only, most important first. Do not praise, do not restate the change.",
}, " ")

-- No line of the format starts with a finding or a verdict, so a reply that only echoes it has
-- neither.
M.FORMAT = table.concat({
    "Write each finding on its own line as `path:line: what is wrong and how to fix it`",
    "(the path relative to the repository root).",
    "End your reply with one line that is exactly `VERDICT: APPROVE` (ready to merge) or",
    "`VERDICT: CHANGES` (something must change).",
}, "\n")

-- `change`: `{ range, diff }`; `answer`: what the fixer said last.
function M.reviewer_prompt(d, round: number, change, answer: string?): string
    local parts = {}
    if round > 1 then
        table.insert(parts, string.format(
            "Round %d of %d of the review of dispatch %s: the fixer worked on your findings. Review the change again as it is now; it covers %s.",
            round,
            M.MAX_ROUNDS,
            d.id,
            change.range
        ))
    else
        table.insert(parts, string.format(
            "You are the reviewer of dispatch %s in H7. Review the change on this branch: it covers %s, in the folder you are in; you may read files and run git to see more. Do not edit files.",
            d.id,
            change.range
        ))
    end
    table.insert(parts, M.REVIEW_INSTRUCTIONS)
    table.insert(parts, M.FORMAT)
    table.insert(parts, REPLY)
    if answer and answer ~= "" then
        table.insert(parts, "What the fixer said:\n" .. fence(cut(answer, 4000)))
    end
    table.insert(parts, fence(change.diff or "", "diff"))
    table.insert(parts, "The issue this change should fix:\n" .. issue_block(d))
    return table.concat(parts, "\n\n")
end

local VERDICTS = { approve = "approve", approved = "approve", changes = "changes", reject = "changes" }

-- `{ verdict = "approve" | "changes" | nil, findings = { { path, line, text } } }`: the verdict
-- is the last `VERDICT: X` line, findings are `path:line: text` lines; lines inside ``` fences
-- are skipped. `data` (an h7_reply with structured data) wins.
function M.parse(text: string?, data: any?)
    local verdict, findings, fenced = nil, {}, false
    for _, raw in string.split(text or "", "\n") do
        local line = string.gsub(raw, "\r$", "")
        if string.match(line, "^%s*```") then
            fenced = not fenced
        elseif not fenced then
            local v = string.match(line, "^%s*%**VERDICT%**:%s*%**(%a+)%**%s*%.?%s*$")
            if v and VERDICTS[string.lower(v)] then
                verdict = VERDICTS[string.lower(v)]
            else
                local path, number, what = string.match(line, "^%s*[-*]?%s*`?([%w%._/\\%-]+)`?:(%d+):%s*(.+)$")
                if path and string.find(path, "%a") then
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
                end
            end
            findings = list
        end
    end
    return { verdict = verdict, findings = findings }
end

function M.finding(f): string
    if f.path and f.line then
        return string.format("%s:%d: %s", f.path, f.line, f.text)
    end
    return f.text
end

-- The findings sent back to the fixer.
function M.handback(d, result, reply: string, round: number): string
    local lines = {
        string.format(
            "Review round %d of dispatch %s: the reviewer asks for changes. Fix what is right and commit it; say briefly why you skip anything you disagree with. End with a short note of what you fixed and what you skipped. %s The change is then reviewed again.",
            round,
            d.id,
            REPLY
        ),
        "",
    }
    if #result.findings > 0 then
        for _, f in result.findings do
            table.insert(lines, "- " .. M.finding(f))
        end
    else
        table.insert(lines, fence(cut(reply, 8000)))
    end
    return table.concat(lines, "\n")
end

-- `round 1: changes (2 findings)`.
function M.round_line(r): string
    if r.verdict == "approve" then
        return string.format("Round %d: approved", r.round)
    elseif r.verdict == "changes" then
        return string.format("Round %d: changes requested (%d finding%s)", r.round, r.findings, if r.findings == 1 then "" else "s")
    end
    return string.format("Round %d: no clear verdict", r.round)
end

-- The pull request body; it starts with `header`.
function M.pr_body(d, summary: string?, rounds, version: string?): string
    local lines = M.header(d, version)
    table.insert(lines, "")
    if d.issue_number then
        table.insert(lines, string.format("Issue: %s", d.issue_url or ("#" .. d.issue_number)))
    else
        table.insert(lines, "Issue (from the user):")
        for _, l in string.split(cut(d.issue_body or d.title or "", 2000), "\n") do
            table.insert(lines, "> " .. string.gsub(l, "\r$", ""))
        end
    end
    table.insert(lines, "")
    table.insert(lines, "## Summary")
    table.insert(lines, "")
    local s = trim(summary or "")
    table.insert(lines, if s ~= "" then cut(s, 6000) else "(the fixer gave no summary)")
    table.insert(lines, "")
    table.insert(lines, "## Review")
    table.insert(lines, "")
    for _, r in rounds or {} do
        table.insert(lines, "- " .. M.round_line(r))
    end
    table.insert(lines, "")
    table.insert(lines, string.format("Dispatch %s, branch `%s`: a fixer and a reviewer session in H7.", d.id, d.branch))
    if d.issue_number then
        table.insert(lines, "")
        table.insert(lines, string.format("Closes #%d", d.issue_number))
    end
    return table.concat(lines, "\n")
end

-- `3m`, `2h05m`.
function M.age(ms: number): string
    local s = math.max(0, math.floor(ms / 1000))
    if s < 60 then
        return s .. "s"
    elseif s < 3600 then
        return (s // 60) .. "m"
    elseif s < 86400 then
        return string.format("%dh%02dm", s // 3600, (s % 3600) // 60)
    end
    return (s // 86400) .. "d"
end

return M
