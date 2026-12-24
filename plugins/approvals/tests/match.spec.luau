--!strict
local Match = require("../src/match")

local function call(name: string, kind: string, subjects: { string }): ToolCall
	return (
		{ Id = "t1", Name = name, Kind = kind, Verb = "", Target = "", Subjects = subjects, Input = {}, AtMs = 0 } :: any
	) :: ToolCall
end

describe("patterns", function()
	it("reads Tool and Tool(glob)", function()
		local tool, glob = Match.parse("Bash(rm -rf *)")
		expect(tool):toBe("Bash")
		expect(glob):toBe("rm -rf *")
		tool, glob = Match.parse("  NotebookEdit ")
		expect(tool):toBe("NotebookEdit")
		expect(glob):toBeNil()
		expect((Match.parse("not a pattern"))):toBeNil()
	end)

	it("matches notebooks, hosts and globs as documented", function()
		local list = { "NotebookEdit(**/*.ipynb)", "WebFetch(*.Internal)", "Bash(echo **/report)", "Read(?.txt)" }
		local function first(c: ToolCall): string?
			return (Match.first(list, c, false))
		end
		expect(first(call("NotebookEdit", "edit", { "/w/a.ipynb" }))):toBe("NotebookEdit(**/*.ipynb)")
		expect(first(call("NotebookEdit", "edit", { "/w/a.py" }))):toBeNil()
		-- Hosts are matched in any case.
		expect(first(call("WebFetch", "web", { "wiki.internal" }))):toBe("WebFetch(*.Internal)")
		-- `**/` drops a folder only in paths.
		expect(first(call("Bash", "run", { "echo report" }))):toBeNil()
		expect(first(call("Bash", "run", { "echo a/b/report" }))):toBe("Bash(echo **/report)")
		-- `?` is one character, not one byte.
		expect(first(call("Read", "look", { "é.txt" }))):toBe("Read(?.txt)")
		expect(first(call("Read", "look", { "ab.txt" }))):toBeNil()
	end)

	it("keeps * inside one folder of a path", function()
		expect(Match.glob("src/*.rs", "src/a.rs", true)):toBe(true)
		expect(Match.glob("src/*.rs", "src/a/b.rs", true)):toBe(false)
		expect(Match.glob("src/**.rs", "src/a/b.rs", true)):toBe(true)
		expect(Match.glob("echo *", "echo a/b", false)):toBe(true)
	end)

	it("reads a path pattern as H7 reads paths on Windows", function()
		local c = call("Write", "create", { "c:/repo/.env" })
		expect((Match.first({ "Write(C:\\Repo\\.ENV)" }, c, true))):toBe("Write(C:\\Repo\\.ENV)")
		expect((Match.first({ "Write(C:\\Repo\\.ENV)" }, c, false))):toBeNil()
	end)

	it("matches the tool name by glob too", function()
		local c = call("mcp__h7__git_status", "mcp", {})
		expect((Match.first({ "mcp__h7__*" }, c, false))):toBe("mcp__h7__*")
		-- No subjects: a glob in parentheses never matches.
		expect((Match.first({ "mcp__h7__*(x)" }, c, false))):toBeNil()
	end)

	it("stays quick with many stars", function()
		-- Tried naively, this pattern takes billions of steps on 60 `a`s.
		local c = call("Bash", "run", { string.rep("a", 60) })
		expect((Match.first({ "Bash(*a*a*a*a*a*a*a*a*b)" }, c, false))):toBeNil()
	end)
end)

describe("offer", function()
	it("keeps the known scopes H7 offered, in its order", function()
		expect(Match.offer({ "global", "session", "nowhere" }, { "session", "folder", "global" })):toEqual({
			"session",
			"global",
		})
		expect(Match.offer({ "session" }, {})):toEqual({})
	end)
end)

describe("a Codex file change (Patch)", function()
	-- As h7-codex maps a fileChange's approval: {"changes": [...]}.
	local function patch(paths: { string }, moves: { [number]: string }?): ToolCall
		local changes = {}
		for i, path in paths do
			local kind: { [string]: any } = { type = "update" }
			if moves and moves[i] then
				kind.move_path = moves[i]
			end
			table.insert(changes, { path = path, kind = kind, diff = "" })
		end
		return (
			{
				Id = "t1",
				Name = "Patch",
				Kind = "other",
				Verb = "Patch",
				Target = "",
				Subjects = {},
				Input = { changes = changes },
				AtMs = 0,
			} :: any
		) :: ToolCall
	end
	local function raw(input: any): ToolCall
		return (
			{
				Id = "t1",
				Name = "Patch",
				Kind = "other",
				Verb = "Patch",
				Target = "",
				Subjects = {},
				Input = input,
				AtMs = 0,
			} :: any
		) :: ToolCall
	end

	it("is checked against file patterns for every path", function()
		local deny = { "Edit(**/.env)", "Write(**/secrets/*)" }
		local ask = { "MultiEdit(**/Cargo.toml)", "Patch(**/*.lock)" }
		expect((Match.first(deny, patch({ "/repo/src/main.rs" }), false))):toBeNil()
		-- One denied path among several denies the whole change.
		expect((Match.first(deny, patch({ "/repo/src/main.rs", "/repo/app/.env" }), false))):toBe("Edit(**/.env)")
		expect((Match.first(deny, patch({ "/repo/secrets/key" }), false))):toBe("Write(**/secrets/*)")
		expect((Match.first(ask, patch({ "/repo/src/main.rs", "/repo/Cargo.toml" }), false))):toBe(
			"MultiEdit(**/Cargo.toml)"
		)
		expect((Match.first(ask, patch({ "/repo/Cargo.lock" }), false))):toBe("Patch(**/*.lock)")
		-- A file moved onto a denied path counts too.
		expect((Match.first(deny, patch({ "/repo/env.example" }, { "/repo/.env" }), false))):toBe("Edit(**/.env)")
		-- Backslashes read as `/`.
		expect((Match.first(deny, patch({ "C:\\repo\\.env" }), false))):toBe("Edit(**/.env)")
		-- Patch patterns stay Codex's: Edit itself is not matched by them.
		local edit = call("Edit", "edit", { "/repo/Cargo.lock" })
		expect((Match.first(ask, edit, false))):toBeNil()
	end)

	it("is matched by a bare file tool pattern, not by Read", function()
		expect((Match.first({ "Write" }, patch({ "/repo/notes" }), false))):toBe("Write")
		expect((Match.first({ "Read(**)" }, patch({ "/repo/notes" }), false))):toBeNil()
	end)

	it("also reads each path from the thread's folder", function()
		local deny = { "Edit(/repo/secrets/*)" }
		local ask = { "Write(/repo/*.toml)" }
		expect((Match.first(deny, patch({ "notes" }), false, "/repo"))):toBeNil()
		expect((Match.first(deny, patch({ "secrets/key" }), false, "/repo"))):toBe("Edit(/repo/secrets/*)")
		expect((Match.first(ask, patch({ "./Cargo.toml" }), false, "/repo"))):toBe("Write(/repo/*.toml)")
		-- `.` and `..` do not hide a path, relative or full.
		expect((Match.first(deny, patch({ "src/../secrets/key" }), false, "/repo"))):toBe("Edit(/repo/secrets/*)")
		expect((Match.first(deny, patch({ "../repo/secrets/key" }), false, "/repo"))):toBe("Edit(/repo/secrets/*)")
		expect((Match.first(deny, patch({ "/repo/src/./../secrets//key" }), false))):toBe("Edit(/repo/secrets/*)")
		-- Backslashes in both the folder and the path, and any case on Windows.
		expect((Match.first(deny, patch({ "secrets\\key" }), true, "C:\\x"))):toBeNil()
		local win = { "Edit(C:/Repo/Secrets/*)" }
		expect((Match.first(win, patch({ "secrets\\key" }), true, "C:\\repo"))):toBe("Edit(C:/Repo/Secrets/*)")
	end)

	it("whose files are not known could match any file glob", function()
		local deny = { "Edit(**/.env)" }
		local denied, unsure = Match.first(deny, raw({ changes = {} }), false)
		expect(denied):toBeNil()
		expect(unsure):toBe("Edit(**/.env)")
		denied, unsure = Match.first(deny, raw({}), false)
		expect(unsure):toBe("Edit(**/.env)")
		-- Known files that match nothing pass.
		denied, unsure = Match.first(deny, patch({ "/repo/notes" }), false)
		expect(denied):toBeNil()
		expect(unsure):toBeNil()
		-- Patterns for other tools leave it alone.
		denied, unsure = Match.first({ "Read(**)" }, raw({}), false)
		expect(unsure):toBeNil()
	end)
end)
