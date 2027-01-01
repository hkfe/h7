--!strict
-- /wt on the 0.6 harness, with H7's gates. Where the spec gives no
-- workspace, Git is refused h7/no_workspace: those cases check what /wt
-- says and that it keeps running.

local T1 = "h7://you/laptop/thread/t1"

local CREATED = {
	{
		Seq = 1,
		Kind = "thread.created",
		TimeMs = 0,
		Json = "{\"cwd\":\"/work/api\",\"backend\":\"claude\"}",
		Taint = 0,
	},
}

-- The text of the last note /wt sent, which must be to the window that
-- ran it.
local function noteText(h: any): string?
	local last = nil
	for _, intent in h:Intents() do
		if intent.Kind == "notify" then
			last = intent
		end
	end
	if not last then
		return nil
	end
	expect(last.Note.Group):toBe("worktrees")
	expect(last.To):toBe("window")
	return last.Note.Text
end

describe("/wt on H7", function()
	it("asks for a thread when it runs outside one", function()
		local h = H7Test.new()
		h:Start()
		expect(h:Command("wt", "list")):toBe(true)
		expect(noteText(h)):toContain("open a thread")
	end)

	it("says the usage for a verb it does not know", function()
		local h = H7Test.new()
		h:Start()
		h:Command("wt", "move x")
		expect(noteText(h)):toContain("usage: /wt")
	end)

	it("reads the thread's folder, and says why when Git is refused", function()
		local h = H7Test.new()
		h:Stub("Threads", "Transcript", CREATED)
		h:Start()
		local refused = h:ExpectRefusal("h7/no_workspace", function()
			h:Command("wt", "new feat/x", T1)
		end)
		expect(h:Calls("Threads")[1].Args.Thread):toBe(T1)
		expect(refused.Tool):toBe("git:read")
		expect(#h:Calls("Git")):toBe(0)
		expect(noteText(h)):toContain("wt:")
		expect(h:Status().Status):toBe("running")
	end)

	it("says the folder is not in a repository when Git answers h7/git_not_repo", function()
		local h = H7Test.new()
		h:Workspace("/work", "read")
		h:Stub("Threads", "Transcript", CREATED)
		h:Stub("Git", "Worktrees", H7Test.Error("h7/git_not_repo", "/work/api is not in a git repository"))
		h:Start()
		h:Command("wt", "list", T1)
		h:Advance(0)
		expect(#h:Calls("Git")):toBe(1)
		expect(noteText(h)):toContain("this thread's folder is not in a git repository")
		expect(h:LastRefusal()):toBeNil()
	end)

	it("raises worktrees/git_failed with git's words when it cannot check a branch out", function()
		local h = H7Test.new()
		h:Workspace("/work", "write")
		h:Consent("git:write", true)
		h:Consent("files:write", true)
		h:Consent("exec:run", true)
		h:Stub("Threads", "Transcript", CREATED)
		h:Stub("Git", "Worktrees", { { Path = "/work/api", Branch = "main", Bare = false, Locked = false } })
		h:Stub("Files", "Exists", { Exists = true, Dir = false })
		h:Stub("Git", "AddWorktree", H7Test.Error("h7/git_failed", "fatal: a branch named 'feat/x' already exists"))
		h:Stub("Exec", "Run", {
			Code = 128,
			Stdout = "",
			Stderr = "fatal: 'feat/x' is already checked out",
			Truncated = false,
		})
		h:Start()
		h:Command("wt", "new feat/x", T1)
		h:Advance(0)
		expect(#h:Calls("Exec")):toBe(1)
		expect(noteText(h)):toBe("wt: git worktree add failed: fatal: 'feat/x' is already checked out")
		expect(h:Status().Status):toBe("running")
	end)
end)
