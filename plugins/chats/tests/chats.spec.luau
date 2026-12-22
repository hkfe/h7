--!strict

describe("/clear", function()
	-- parity: P-CHATS-01
	it("starts the new chat in the thread's folder, not the window's first one", function()
		local h = H7Test.new()
		local a = h:Session({ Cwd = "/work/a" })
		local b = h:Session({ Cwd = "/work/b" })
		local win = h:Window({ Session = a })
		h:Start()
		win:OpenSession(b)
		win:Command("/clear")
		expect(win.Actions[#win.Actions]):toBe("new /work/b")
	end)
end)

describe("the other commands", function()
	-- parity: P-CHATS-02
	it("rename, remove the name, pin, unpin and resume", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/rename x")
		expect(h:NameOf(s)):toBe("x")
		expect(win.Toasts[#win.Toasts]):toBe("renamed to x")

		-- Alone, /rename opens a field; enter on it empty removes the name.
		win:Command("/rename")
		expect(win:Front()):toMatch("Rename this chat")
		win:Press("enter")
		expect(h:NameOf(s)):toBeNil()
		expect(win.Toasts[#win.Toasts]):toBe("name removed")
		expect(win:Front()):toBe("")

		win:Command("/pin")
		expect(h:PinnedOf(s)):toBe(true)
		expect(win.Toasts[#win.Toasts]):toBe("pinned")
		win:Command("/unpin")
		expect(h:PinnedOf(s)):toBe(false)
		expect(win.Toasts[#win.Toasts]):toBe("unpinned")

		win:Command("/resume")
		expect(win.Actions[#win.Actions]):toBe("resume")
	end)

	it("says why when there is no chat to name yet", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work" })
		s:Set("ChatId", nil)
		local win = h:Window({ Session = s })
		local home = h:Window()
		h:Start()

		win:Command("/pin")
		expect(win.Toasts[#win.Toasts]):toBe("send a message first: the chat has no id yet")
		home:Command("/rename x")
		expect(home.Toasts[#home.Toasts]):toBe("open a chat first")
	end)
end)
