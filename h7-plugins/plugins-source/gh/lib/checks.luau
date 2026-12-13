-- Pure functions over `gh pr view --json` output: the PR's checks, summarised. No host calls, so
-- tests load this file on its own.

local checks = {}

export type Check = {
    name: string,
    workflow: string?,
    state: "pass" | "fail" | "pending" | "skip",
    conclusion: string,
    url: string?,
    job: string?, -- the Actions job id, for `gh run view --job <id> --log-failed`
    started: string?,
}

local FAIL = {
    FAILURE = true, TIMED_OUT = true, CANCELLED = true, ACTION_REQUIRED = true,
    STARTUP_FAILURE = true, ERROR = true, STALE = true,
}
local SKIP = { SKIPPED = true, NEUTRAL = true }

local function classify(item): (string, string)
    if item.__typename == "StatusContext" or item.context ~= nil then
        local state = tostring(item.state or "")
        if state == "SUCCESS" then
            return "pass", state
        elseif state == "PENDING" or state == "EXPECTED" then
            return "pending", state
        end
        return "fail", state
    end
    local status = tostring(item.status or "")
    if status ~= "COMPLETED" then
        return "pending", status
    end
    local conclusion = tostring(item.conclusion or "")
    if conclusion == "SUCCESS" then
        return "pass", conclusion
    elseif SKIP[conclusion] then
        return "skip", conclusion
    elseif FAIL[conclusion] then
        return "fail", conclusion
    end
    return "pending", conclusion
end

--- The checks of a PR, one per name and workflow: a rerun replaces the earlier run.
function checks.list(rollup): { Check }
    local latest: { [string]: Check } = {}
    local order = {}
    for _, item in (if type(rollup) == "table" then rollup else {}) do
        if type(item) == "table" then
            local name = tostring(item.name or item.context or "check")
            local workflow = if type(item.workflowName) == "string" and item.workflowName ~= "" then item.workflowName else nil
            local state, conclusion = classify(item)
            local url = item.detailsUrl or item.targetUrl
            url = if type(url) == "string" then url else nil
            local c: Check = {
                name = name,
                workflow = workflow,
                state = state :: any,
                conclusion = conclusion,
                url = url,
                job = if url then string.match(url, "/actions/runs/%d+/job/(%d+)") else nil,
                started = if type(item.startedAt) == "string" then item.startedAt else nil,
            }
            local key = (workflow or "") .. "\0" .. name
            local old = latest[key]
            if not old then
                table.insert(order, key)
                latest[key] = c
            elseif c.started == nil or (old.started ~= nil and c.started >= old.started) then
                -- A run that has not started (a queued rerun) is the latest; else ISO 8601 times
                -- compare as strings.
                latest[key] = c
            end
        end
    end
    local out = {}
    for _, key in order do
        table.insert(out, latest[key])
    end
    return out
end

--- Counts by state: { pass, fail, pending, skip, total }.
function checks.count(list: { Check })
    local n = { pass = 0, fail = 0, pending = 0, skip = 0, total = #list }
    for _, c in list do
        n[c.state] += 1
    end
    return n
end

--- The overall state: "fail" as soon as one check failed, else "pending", else "pass";
--- nil without checks that count (skipped ones do not).
function checks.overall(list: { Check }): string?
    local n = checks.count(list)
    if n.total - n.skip == 0 then
        return nil
    elseif n.fail > 0 then
        return "fail"
    elseif n.pending > 0 then
        return "pending"
    end
    return "pass"
end

--- Status line segments for a PR: `#12 ✓`, `#12 ● 3/7`, `#12 ✗ 2`, plus draft, review and merge
--- state when they matter.
function checks.segments(pr)
    if type(pr) ~= "table" or type(pr.number) ~= "number" then
        return nil
    end
    local list = checks.list(pr.statusCheckRollup)
    local n = checks.count(list)
    local overall = checks.overall(list)
    local label = "#" .. pr.number
    local state = tostring(pr.state or "OPEN")
    if state == "MERGED" then
        return { { text = label .. " merged", tone = "ok" } }
    elseif state == "CLOSED" then
        return { { text = label .. " closed", tone = "dim" } }
    end
    if pr.isDraft then
        label ..= " draft"
    end
    local out = {}
    if overall == "fail" then
        table.insert(out, { text = label .. " ✗ " .. n.fail, tone = "error" })
    elseif overall == "pending" then
        -- Skipped checks count for neither side.
        table.insert(out, { text = string.format("%s ● %d/%d", label, n.pass + n.fail, n.total - n.skip), tone = "warn" })
    elseif overall == "pass" then
        table.insert(out, { text = label .. " ✓", tone = "ok" })
    else
        table.insert(out, { text = label, tone = "dim" })
    end
    local review = tostring(pr.reviewDecision or "")
    if review == "APPROVED" then
        table.insert(out, { text = "approved", tone = "ok" })
    elseif review == "CHANGES_REQUESTED" then
        table.insert(out, { text = "changes requested", tone = "warn" })
    end
    if pr.mergeable == "CONFLICTING" then
        table.insert(out, { text = "conflicts", tone = "error" })
    end
    return out
end

--- The last `max_lines` lines of a failed job's log, at most `max_bytes`, with gh's
--- `<job>\t<step>\t<timestamp> ` prefixes reduced to the text.
function checks.log_tail(log: string, max_lines: number, max_bytes: number): string
    local lines = {}
    for line in string.gmatch(log, "[^\n]+") do
        line = string.gsub(line, "\r$", "")
        -- `test (ubuntu)\tRun cargo test\t2026-01-01T00:00:00.0000000Z text`
        local text = string.match(line, "^[^\t]*\t[^\t]*\t%d%d%d%d%-%d%d%-%d%dT[%d:.]+Z ?(.*)$")
        line = text or line
        line = string.gsub(line, "\27%[[%d;]*m", "")
        table.insert(lines, line)
    end
    local first = math.max(1, #lines - max_lines + 1)
    local out = table.concat(lines, "\n", first)
    if #out > max_bytes then
        out = string.sub(out, #out - max_bytes + 1)
        -- Drop the cut first line, or at least the cut character's continuation bytes.
        out = string.match(out, "^[^\n]*\n(.*)$") or string.gsub(out, "^[\128-\191]+", "")
    end
    return out
end

return table.freeze(checks)
