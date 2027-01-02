--!strict
-- The context sources on the 0.6 harness, with H7's gates: @diff and
-- @branch read the thread's folder with the Git service and run git in a
-- workspace the spec gives, with the consent to run it.

local T1 = "thread/t1"

local function created(cwd: string)
	return { { Seq = 1, Kind = "thread.created", TimeMs = 0, Json = `\{"cwd":"{cwd}"\}`, Taint = 0 } }
end

local function status(more: { [string]: any }?): { [string]: any }
	local s: { [string]: any } = {
		Branch = "feature/login",
		Ahead = 0,
		Behind = 0,
		Staged = 0,
		Unstaged = 0,
		Untracked = 0,
		Conflicted = 0,
		Detached = false,
	}
	for k, v in more or {} do
		s[k] = v
	end
	return s
end

local PATCH = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n"

type Run = { Code: number, Out: string, Err: string }

type World = { h: any, runs: { { Args: { string }, Cwd: string? } }, answers: { [string]: Run } }

-- A fake H7 with one thread in /work/app, a workspace there, consent to
-- run git, and the status given. git answers by its arguments.
local function world(gitStatus: { [string]: any }?): World
	local w: World = { h = H7Test.new(), runs = {}, answers = {} }
	local h = w.h
	h:Workspace("/work", "write")
	h:Consent("exec:run", true)
	h:Stub("Threads", "List", {})
	h:Stub("Threads", "Transcript", created("/work/app"))
	h:Stub("Git", "Status", gitStatus)
	h:Stub("Exec", "Run", function(args)
		table.insert(w.runs, { Args = args.Args, Cwd = args.Cwd })
		local run = w.answers[table.concat(args.Args, " ")] or { Code = 0, Out = "", Err = "" }
		return { Code = run.Code, Stdout = run.Out, Stderr = run.Err, Truncated = false }
	end)
	return w
end

local function ids(choices: { any }): string
	local out = {}
	for _, c in choices do
		table.insert(out, c.Id)
	end
	return table.concat(out, " ")
end

describe("@diff", function()
	it("offers both sides together and each side that has changes", function()
		local w = world(status({ Staged = 2, Unstaged = 1 }))
		w.h:Start()
		local found = w.h:Search("diff", "", T1)
		expect(ids(found)):toBe("all staged unstaged")
		expect(found[1].Detail):toBe("2 staged, 1 unstaged")
		expect(found[2].Detail):toBe("2 files")
		expect(found[3].Detail):toBe("1 file")
		expect(w.h:Calls("Git")[1].Args.Folder):toBe("/work/app")
		expect(#w.runs):toBe(0)
	end)

	it("finds what the query names, and nothing in a clean repository", function()
		local w = world(status({ Staged = 0, Unstaged = 3 }))
		w.h:Start()
		expect(ids(w.h:Search("diff", "ALL", T1))):toBe("all")
		-- The label counts too: "staged and unstaged" has it.
		expect(ids(w.h:Search("diff", "UNST", T1))):toBe("all unstaged")
		expect(ids(w.h:Search("diff", "", T1))):toBe("all unstaged")

		local clean = world(status())
		clean.h:Start()
		expect(#clean.h:Search("diff", "", T1)):toBe(0)
	end)

	it("finds nothing outside a repository", function()
		local w = world(nil)
		w.h:Start()
		expect(#w.h:Search("diff", "", T1)):toBe(0)
		expect(#w.h:Search("branch", "", T1)):toBe(0)
	end)

	it("fetches the staged and unstaged diff against HEAD", function()
		local w = world(status({ Staged = 1, Unstaged = 1, Untracked = 2 }))
		w.answers["diff --no-color --no-ext-diff HEAD"] = { Code = 0, Out = PATCH, Err = "" }
		w.h:Start()
		local item = w.h:Fetch("diff", "all", T1)
		expect(item.Source):toBe("git.diff")
		expect(item.Kind):toBe("diff")
		expect(item.Text):toBe(PATCH)
		expect(item.Title):toBe("git diff: staged and unstaged (2 files untracked, not shown)")
		expect(#w.runs):toBe(1)
		expect(w.runs[1].Cwd):toBe("/work/app")
		local exec = w.h:Calls("Exec")[1]
		expect(exec.Args.Program):toBe("git")
	end)

	it("fetches one side alone", function()
		local w = world(status({ Staged = 1, Untracked = 1 }))
		w.answers["diff --no-color --no-ext-diff --cached"] = { Code = 0, Out = PATCH, Err = "" }
		w.h:Start()
		local staged = w.h:Fetch("diff", "staged", T1)
		expect(staged.Title):toBe("git diff: staged")
		expect(staged.Text):toBe(PATCH)
		local unstaged = w.h:Fetch("diff", "unstaged", T1)
		expect(unstaged.Title):toBe("git diff: unstaged (1 file untracked, not shown)")
		expect(unstaged.Text):toBe("no changes\n")
		expect(table.concat(w.runs[2].Args, " ")):toBe("diff --no-color --no-ext-diff")
	end)

	it("reads both sides on a branch with no commit yet", function()
		local w = world(status({ Staged = 1, Unstaged = 1 }))
		w.answers["diff --no-color --no-ext-diff HEAD"] =
			{ Code = 128, Out = "", Err = "fatal: ambiguous argument 'HEAD'" }
		w.answers["diff --no-color --no-ext-diff --cached"] = { Code = 0, Out = "staged\n", Err = "" }
		w.answers["diff --no-color --no-ext-diff"] = { Code = 0, Out = "unstaged\n", Err = "" }
		w.h:Start()
		expect(w.h:Fetch("diff", "all", T1).Text):toBe("staged\nunstaged\n")
	end)

	it("reads the folder without drawing a segment for the thread", function()
		local w = world(status({ Unstaged = 1 }))
		w.h:Start()
		expect(ids(w.h:Search("diff", "", T1))):toBe("all unstaged")
		w.h:Advance(2000)
		expect(w.h:Mount("branch-thread-t1")):toBeNil()
		expect(#w.h:Calls("Git")):toBe(1)
	end)

	it("fails with git's words, for an unknown id and outside a repository", function()
		local w = world(status({ Unstaged = 1 }))
		w.answers["diff --no-color --no-ext-diff"] = { Code = 129, Out = "", Err = "fatal: bad config\n" }
		w.h:Start()
		expect(function()
			w.h:Fetch("diff", "unstaged", T1)
		end):toThrow("fatal: bad config")
		expect(function()
			w.h:Fetch("diff", "yesterday", T1)
		end):toThrow("h7/context_failed")

		local none = world(nil)
		none.h:Start()
		expect(function()
			none.h:Fetch("diff", "all", T1)
		end):toThrow("not in a git repository")
	end)
end)

describe("@branch", function()
	it("offers the current branch with where it stands", function()
		local w = world(status({ Ahead = 2, Behind = 1, Staged = 3 }))
		w.h:Start()
		local found = w.h:Search("branch", "", T1)
		expect(#found):toBe(1)
		expect(found[1].Id):toBe("current")
		expect(found[1].Label):toBe("feature/login")
		expect(found[1].Detail):toBe("2 to push, 1 to pull, 3 staged")
		expect(#w.h:Search("branch", "login", T1)):toBe(1)
		expect(#w.h:Search("branch", "main", T1)):toBe(0)
	end)

	it("fetches the branch, its upstream, its changes and the latest commits", function()
		local w = world(status({ Ahead = 2, Untracked = 1 }))
		w.answers["rev-parse --abbrev-ref --symbolic-full-name @{upstream}"] =
			{ Code = 0, Out = "origin/feature/login\n", Err = "" }
		w.answers["log --no-color -n 20 --format=%h %s (%an, %ar)"] =
			{ Code = 0, Out = "abc1234 Add login (Ann, 2 hours ago)\n", Err = "" }
		w.h:Start()
		local item = w.h:Fetch("branch", "current", T1)
		expect(item.Source):toBe("git.branch")
		expect(item.Kind):toBe("text")
		expect(item.Title):toBe("git branch: feature/login")
		expect(item.Text):toBe(table.concat({
			"Branch: feature/login",
			"Upstream: origin/feature/login, 2 to push",
			"Changes: 1 untracked",
			"",
			"Latest commits:",
			"abc1234 Add login (Ann, 2 hours ago)",
			"",
		}, "\n"))
	end)

	it("says when there is no upstream, no change and no commit yet", function()
		local w = world(status({ Branch = "main" }))
		w.answers["rev-parse --abbrev-ref --symbolic-full-name @{upstream}"] =
			{ Code = 128, Out = "", Err = "fatal: no upstream configured for branch 'main'" }
		w.answers["log --no-color -n 20 --format=%h %s (%an, %ar)"] =
			{ Code = 128, Out = "", Err = "fatal: your current branch 'main' does not have any commits yet" }
		w.h:Start()
		local text = w.h:Fetch("branch", "current", T1).Text
		expect(text):toContain("Upstream: none\n")
		expect(text):toContain("Changes: none\n")
		expect(text):toContain("Latest commits: none yet\n")
	end)

	it("says when git could not read the upstream or the commits", function()
		local w = world(status({ Ahead = 1 }))
		w.answers["rev-parse --abbrev-ref --symbolic-full-name @{upstream}"] =
			{ Code = 128, Out = "", Err = "fatal: not a git repository" }
		w.answers["log --no-color -n 20 --format=%h %s (%an, %ar)"] =
			{ Code = 128, Out = "", Err = "fatal: bad object HEAD" }
		w.h:Start()
		local text = w.h:Fetch("branch", "current", T1).Text
		expect(text):toContain("Upstream: not read (fatal: not a git repository)\n")
		expect(text):toContain("Latest commits: not read (fatal: bad object HEAD)\n")
	end)

	it("still tells the branch when H7 will not run git", function()
		local w = world(status({ Detached = true }))
		w.h:Consent("exec:run", false)
		w.h:Start()
		local item: any
		w.h:ExpectRefusal("h7/consent_needed", function()
			item = w.h:Fetch("branch", "current", T1)
		end)
		expect(item.Title):toBe("git branch: detached")
		expect(item.Text):toContain("Branch: none, a detached head\n")
		expect(item.Text):toContain("Upstream: not read (")
		expect(item.Text):toContain("Latest commits: not read (")
		expect(#w.runs):toBe(0)
		expect(w.h:Status().Status):toBe("running")
	end)

	it("fails for an id it does not give", function()
		local w = world(status())
		w.h:Start()
		expect(function()
			w.h:Fetch("branch", "main", T1)
		end):toThrow("h7/context_failed")
	end)
end)
