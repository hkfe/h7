--!strict

local TRANSCRIPT: { Entry } = {
	{ Type = "user", Id = "u1", Text = "make an api" },
	{ Type = "text", Id = "t1", Text = "done" },
	{ Type = "user", Id = "u2", Text = "add auth" },
	{ Type = "text", Id = "t2", Text = "added" },
}

local function world()
	local h = H7Test.new()
	local s = h:Session({ Cwd = "/work/api", Transcript = TRANSCRIPT })
	local win = h:Window({ Session = s })
	h:Start()
	h:RenameAsUser(s, "api")
	return h, s, win
end

describe("/fork", function()
	-- parity: P-FORK-01
	it("branches the thread into a new chat named after it, and opens it", function()
		local h, s, win = world()
		win:Command("/fork")
		local new = assert(win.Session:Get())
		expect(new).never:toBe(s)
		expect(win.Actions[#win.Actions]):toBe("session " .. new.Id)
		expect(h:NameOf(new)):toBe("fork: api")
		expect(#h.Chat.Forks):toBe(1)
		expect(h.Chat.Forks[1].Entries):toBe(4)
		expect(new.Cwd):toBe("/work/api")
		-- This thread is left as it was.
		expect(h:NameOf(s)):toBe("api")
	end)

	-- parity: P-FORK-01
	it("takes the name it is given", function()
		local h, _, win = world()
		win:Command("/fork  try2 ")
		expect(h:NameOf(assert(win.Session:Get()))):toBe("try2")
	end)

	it("forks at the focused row in transcript mode", function()
		local h, s, win = world()
		h:Fire("Sessions.UserSent", s, { Id = "u3", Text = "and tests" })
		win:FocusRow("u3")
		win:Command("/fork")
		expect(h.Chat.Forks[1].AtEntry):toBe("u3")
	end)

	it("says why when there is no thread, or the fork fails", function()
		local h = H7Test.new()
		local home = h:Window()
		local s = h:Session({ Cwd = "/work" })
		s:Set("ChatId", nil)
		local win = h:Window({ Session = s })
		h:Start()
		home:Command("/fork")
		expect(home.Toasts[#home.Toasts]):toBe("fork: open a thread first")
		win:Command("/fork")
		expect(win.Toasts[#win.Toasts]):toMatch("^fork: ")
		expect(win.Session:Get()):toBe(s)
	end)
end)
