--!strict
-- A fake H7 for dispatch's specs: a chat in a clone of hkfe/h7 on a branch
-- that tracks origin/staging, a summary model, and a gh that answers as
-- GitHub would. Each spec changes what it needs. It is named .spec.luau
-- as a plugin's tests/ holds only those (spec 13.1); the other specs
-- require it, and its one case (below) runs in each of them too.

local M = {}

M.HOME = "C:/Users/alice/.h7"
M.CLONE = "C:/src/h7"
M.WORKTREE = "C:/src/h7.worktrees/dispatch/12"
-- A linked worktree of the clone a chat may run in, as /wt makes them.
M.LINKED = "C:/src/h7.worktrees/docs"
M.ISSUE = "https://github.com/hkfe/h7/issues/12"
M.PR = "https://github.com/hkfe/h7/pull/34"
M.MODEL =
	"TITLE: Crash when resuming a chat in C:\\Users\\alice\\proj\nKIND: fix\nSUMMARY: H7 crashes on resume. Mail alice@example.com."
M.PR_BODY =
	"<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch, filed from H7 by /dispatch\n\nFixes #12\n\n## Debug\n\n<!-- h7-dispatch-run -->\nfill me\n<!-- /h7-dispatch-run -->\n\n### Tests\n"

function M.result(stdout: string?, code: number?, stderr: string?): RunResult
	return { Code = code or 0, Stdout = stdout or "", Stderr = stderr or "", Truncated = false, DurationMs = 1 }
end

function M.status(root: string, extra: { [string]: any }?): GitStatus
	local status: { [string]: any } = {
		Root = root,
		Branch = "fix/resume",
		Head = "abcdef1234567890",
		Detached = false,
		Upstream = "origin/staging",
		Ahead = 0,
		Behind = 0,
		Staged = 0,
		Unstaged = 0,
		Untracked = 0,
		Conflicted = 0,
		Changed = 0,
		Dirty = false,
		Remote = "https://github.com/hkfe/h7.git",
	}
	for k, v in extra or {} do
		status[k] = v
	end
	return status :: any
end

export type Gh = { [string]: (args: { string }, spec: RunSpec) -> RunResult }

--- gh's answers, by its first two words ("pr list", "issue create").
--- Tests replace entries.
function M.gh(): Gh
	return {
		["api user"] = function(): RunResult
			return M.result("alice\n")
		end,
		["api repos/hkfe/h7/branches/staging"] = function(): RunResult
			return M.result("staging\n")
		end,
		["api repos/hkfe/h7"] = function(): RunResult
			return M.result("staging\n")
		end,
		["issue create"] = function(): RunResult
			return M.result("Creating issue in hkfe/h7\n\n" .. M.ISSUE .. "\n")
		end,
		["issue comment"] = function(): RunResult
			return M.result("")
		end,
		["issue view"] = function(): RunResult
			return M.result("## Debug details\n\n- H7: 0.5.0-test\n- Base: `staging` from your checkout\n")
		end,
		["pr list"] = function(args: { string }): RunResult
			local jq = args[#args]
			if string.find(jq, "baseRefName", 1, true) then
				return M.result("34 staging\n")
			elseif string.find(jq, ".url", 1, true) then
				return M.result(M.PR .. "\n")
			end
			return M.result("[{\"state\":\"MERGED\",\"headRefOid\":\"abc123\"}]")
		end,
		["pr view"] = function(): RunResult
			return M.result(M.PR_BODY)
		end,
		["pr edit"] = function(): RunResult
			return M.result("")
		end,
	}
end

--- The gh and git calls, as "gh issue create ..." lines.
function M.calls(h: H7TestHarness, program: string?): { string }
	local out = {}
	for _, call in h.Exec.Calls do
		if program == nil or call.Program == program then
			table.insert(out, call.Program .. " " .. table.concat(call.Args or {}, " "))
		end
	end
	return out
end

--- The first call whose line starts with `start`, or nil.
function M.call(h: H7TestHarness, start: string): RunSpec?
	for _, call in h.Exec.Calls do
		local line = call.Program .. " " .. table.concat(call.Args or {}, " ")
		if string.sub(line, 1, #start) == start then
			return call
		end
	end
	return nil
end

export type World = {
	h: H7TestHarness,
	s: FakeSession,
	w: FakeWindow,
	gh: Gh,
}

--- A started plugin with a chat in the clone (or in cwd), shown in a window.
function M.new(start: boolean?, cwd: string?): World
	local h = H7Test.new()
	h:SetAbout({ Home = M.HOME, Os = "windows", Arch = "x86_64" })
	h.Git:SetStatus(M.CLONE, M.status(M.CLONE))
	h.Git:SetStatus(
		M.WORKTREE,
		M.status(M.WORKTREE, { Branch = "dispatch/12", Upstream = "origin/dispatch/12", MainRoot = M.CLONE })
	)
	h.Git:SetStatus(M.LINKED, M.status(M.LINKED, { Branch = "docs", MainRoot = M.CLONE }))
	h.Git:SetWorktrees(M.CLONE, {
		{ Path = M.CLONE, Branch = "fix/resume", Head = "abcdef1", Main = true, Locked = false, Prunable = false },
		{ Path = M.LINKED, Branch = "docs", Head = "abcdef1", Main = false, Locked = false, Prunable = false },
	})
	h.Model:Reply(function(): string
		return M.MODEL
	end)
	local gh = M.gh()
	h.Exec:Stub("gh", nil, function(spec: RunSpec): RunResult
		local args = spec.Args or {}
		local answer = gh[(args[1] or "") .. " " .. (args[2] or "")]
		if not answer then
			return M.result("", 1, "unexpected gh " .. table.concat(args, " "))
		end
		return answer(args, spec)
	end)
	h.Exec:Stub("git", nil, function(): RunResult
		return M.result("0\n")
	end)
	local s = h:Session({ Cwd = cwd or M.CLONE, Model = "opus", Mode = "default" })
	local w = h:Window({ Session = s })
	if start ~= false then
		h:Start()
	end
	return { h = h, s = s, w = w, gh = gh }
end

-- The world is what the specs take it for.
describe("the world", function()
	it("has a chat in the clone, on a branch that tracks origin/staging, and a gh that files", function()
		local world = M.new(false)
		expect(world.s.Cwd):toBe(M.CLONE)
		expect(M.status(M.CLONE).Upstream):toBe("origin/staging")
		expect(world.gh["issue create"]({}, {} :: any).Stdout):toContain(M.ISSUE)
	end)
end)

return M
