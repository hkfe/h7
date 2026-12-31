--!strict
-- /wt on the 0.6 harness, with H7's gates. The spec gives no workspace, so
-- Git is refused h7/no_workspace: these cases check what /wt says and that
-- it keeps running.

local T1 = "h7://you/laptop/thread/t1"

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
		h:Stub("Threads", "Transcript", {
			{
				Seq = 1,
				Kind = "thread.created",
				TimeMs = 0,
				Json = "{\"cwd\":\"/work/api\",\"backend\":\"claude\"}",
				Taint = 0,
			},
		})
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
end)
