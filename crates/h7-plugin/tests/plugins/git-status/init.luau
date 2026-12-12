-- Test-only: the §9.1 git-status example. The status function stays fast (100 ms budget):
-- it reads a cache that a timer refreshes with git.
local branches = {}   -- cwd -> branch text
local wanted = {}     -- cwds seen by the status function

local function refresh()
    for cwd in wanted do
        local out = h7.exec("git", { "rev-parse", "--abbrev-ref", "HEAD" }, { cwd = cwd, timeout = 2000 })
        local text = out.code == 0 and string.gsub(out.stdout, "%s+$", "") or nil
        if branches[cwd] ~= text then
            branches[cwd] = text
            h7.status_changed()
        end
    end
end

h7.every(200, refresh)

h7.status(function(ctx)
    if not wanted[ctx.cwd] then
        wanted[ctx.cwd] = true
        h7.after(1, refresh)
    end
    local branch = branches[ctx.cwd]
    return branch and ("⎇ " .. branch) or nil
end)
