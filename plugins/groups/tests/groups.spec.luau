--!strict

local function status(root: string, main: string?, remote: string?): GitStatus
	return {
		Root = root,
		Head = "0123456789",
		Detached = false,
		Ahead = 0,
		Behind = 0,
		Staged = 0,
		Unstaged = 0,
		Untracked = 0,
		Conflicted = 0,
		Changed = 0,
		Dirty = false,
		MainRoot = main,
		Remote = remote,
	}
end

local function last(win): string
	return win.Toasts[#win.Toasts]
end

-- The exported Groups, as a consumer reads it: { [label] = chat ids }.
local function groups(h): { [string]: { string } }
	local out = {}
	for name, group in h:Exported().Groups:Get() do
		expect(group.Name):toBe(name)
		out[name] = group.Chats
	end
	return out
end

describe("/group", function()
	-- parity: P-GROUPS-01
	it("keeps the chosen grouping across restarts, and goes back to config", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/work/api", ChatId = "c1" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/group by folder")
		expect(last(win)):toBe("threads grouped by folder")
		h:Restart()
		win:Command("/group")
		expect(last(win)):toBe("threads grouped by folder; this one: api")

		h:SetSetting("by", "none")
		win:Command("/group by default")
		expect(last(win)):toBe("threads grouped by none (config.toml)")
		h:Restart()
		win:Command("/group")
		expect(last(win)):toBe("threads grouped by none")
	end)

	-- parity: P-GROUPS-01
	it("describes this thread's group and tags", function()
		local h = H7Test.new()
		h.Git:SetStatus("/work/api", status("/work/api", nil, "git@github.com:acme/api.git"))
		local s = h:Session({ Cwd = "/work/api/src", ChatId = "c1" })
		local win = h:Window({ Session = s })
		h:Start()
		win:Command("/tag web")
		win:Command("/tag api")
		win:Command("/group")
		expect(last(win)):toBe("threads grouped by repo; this one: acme/api; tags: api, web")
	end)

	it("refuses a mode it does not know", function()
		local h = H7Test.new()
		local win = h:Window({ Session = h:Session({ Cwd = "/w" }) })
		h:Start()
		win:Command("/group by size")
		expect(last(win)):toBe("group: by repo, folder, tag, none or default")
		win:Command("/group sideways")
		expect(last(win)):toBe("group: /group, or /group by repo|folder|tag|none")
	end)
end)

describe("/tag", function()
	-- parity: P-GROUPS-02
	it("tags, untags and keeps at most 8", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/w", ChatId = "c1" })
		local win = h:Window({ Session = s })
		h:Start()

		win:Command("/tag API")
		expect(last(win)):toBe("tagged api")
		win:Command("/tag")
		expect(last(win)):toBe("tags: api")
		win:Command("/tag -api")
		expect(last(win)):toBe("untagged api")
		win:Command("/tag")
		expect(last(win)):toBe("no tags: /tag <name>")

		for i = 1, 8 do
			win:Command("/tag t" .. i)
		end
		win:Command("/tag t9")
		expect(last(win)):toBe("tag: at most 8 tags")
		h:Restart()
		win:Command("/tag")
		expect(last(win)):toBe("tags: t1, t2, t3, t4, t5, t6, t7, t8")
	end)

	it("refuses odd names, and a thread with no chat yet", function()
		local h = H7Test.new()
		local s = h:Session({ Cwd = "/w" })
		s:Set("ChatId", nil)
		local win = h:Window({ Session = h:Session({ Cwd = "/w" }) })
		local fresh = h:Window({ Session = s })
		h:Start()
		win:Command("/tag a/b")
		expect(last(win)):toBe("tag: letters, digits, _ . - only, at most 32")
		fresh:Command("/tag x")
		expect(last(fresh)):toBe("tag: a chat gets tags after its first message")
	end)
end)

describe("the exported groups", function()
	-- parity: P-GROUPS-03
	it("puts a linked worktree with its main repository, labelled from origin", function()
		local h = H7Test.new()
		h.Git:SetStatus("/w/api", status("/w/api", nil, "https://github.com/acme/api.git"))
		h.Git:SetStatus(
			"/w/api.worktrees/feat-x",
			status("/w/api.worktrees/feat-x", "/w/api", "https://github.com/acme/api.git")
		)
		h.Git:SetStatus("/w/site", status("/w/site"))
		h:Session({ Cwd = "/w/api", ChatId = "c1" })
		h:Session({ Cwd = "/w/api.worktrees/feat-x", ChatId = "c2" })
		h:Session({ Cwd = "/w/site", ChatId = "c3" })
		h:Session({ Cwd = "/w/notes", ChatId = "c4" })
		h:Start()
		expect(groups(h)):toEqual({
			["acme/api"] = { "c1", "c2" },
			site = { "c3" },
			notes = { "c4" },
		})
		local of = h:Exported().GroupOf("c2"):Await()
		expect(of.Name):toBe("acme/api")
	end)

	it("follows the mode: by folder, by tag, none", function()
		local h = H7Test.new()
		h.Git:SetStatus("/w/api", status("/w/api"))
		local a = h:Session({ Cwd = "/w/api", ChatId = "c1" })
		h:Session({ Cwd = "/w/api/docs", ChatId = "c2" })
		local win = h:Window({ Session = a })
		h:Start()
		expect(groups(h)):toEqual({ api = { "c1", "c2" } })

		win:Command("/group by folder")
		expect(groups(h)):toEqual({ api = { "c1" }, docs = { "c2" } })

		win:Command("/tag web")
		win:Command("/group by tag")
		expect(groups(h)):toEqual({ ["#web"] = { "c1" }, untagged = { "c2" } })

		win:Command("/group by none")
		expect(groups(h)):toEqual({})
		expect(h:Exported().GroupOf("c1"):Await()):toBeNil()
	end)

	it("leaves out threads with no chat and threads that ended", function()
		local h = H7Test.new()
		local fresh = h:Session({ Cwd = "/w/a" })
		fresh:Set("ChatId", nil)
		local gone = h:Session({ Cwd = "/w/b", ChatId = "c2" })
		gone:Set("State", "ended")
		h:Session({ Cwd = "/w/c", ChatId = "c3" })
		h:Start()
		expect(groups(h)):toEqual({ c = { "c3" } })
	end)
end)

describe("a 0.4 home", function()
	it("keeps the chosen grouping and each chat's tags", function()
		local h = H7Test.new()
		h:SetStore("v1", 0, { by = "tag", ["tags/c1"] = { "api", "urgent" }, ["tags/c2"] = { "docs" } })
		local s = h:Session({ Cwd = "/work/api", ChatId = "c1" })
		local win = h:Window({ Session = s })
		h:Start()
		win:Command("/group")
		expect(last(win)):toBe("threads grouped by tag; this one: #api; tags: api, urgent")
		expect(h:Store("mode").by):toBe("tag")
		expect(h:Store("tags").c2):toEqual({ list = { "docs" } })
		expect(h:Store("v1")):toEqual({})
	end)

	it("leaves what the user set in 0.5 alone", function()
		local h = H7Test.new()
		h:SetStore("mode", 1, { by = "folder" })
		h:SetStore("tags", 1, { c1 = { list = { "new" } } })
		h:SetStore("v1", 0, { by = "tag", ["tags/c1"] = { "old" } })
		local s = h:Session({ Cwd = "/work/api", ChatId = "c1" })
		local win = h:Window({ Session = s })
		h:Start()
		win:Command("/group")
		expect(last(win)):toBe("threads grouped by folder; this one: api; tags: new")
		expect(h:Store("mode").by):toBe("folder")
		expect(h:Store("tags").c1):toEqual({ list = { "new" } })
	end)
end)
