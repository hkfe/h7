--!strict
local Match = require("../src/match")

local function call(name: string, kind: string, subjects: { string }): ToolCall
	return ({ Id = "t1", Name = name, Kind = kind, Verb = "", Target = "", Subjects = subjects, Input = {}, AtMs = 0 } :: any) :: ToolCall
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
			return Match.first(list, c, false)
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
		expect(Match.first({ "Write(C:\\Repo\\.ENV)" }, c, true)):toBe("Write(C:\\Repo\\.ENV)")
		expect(Match.first({ "Write(C:\\Repo\\.ENV)" }, c, false)):toBeNil()
	end)

	it("matches the tool name by glob too", function()
		local c = call("mcp__h7__git_status", "mcp", {})
		expect(Match.first({ "mcp__h7__*" }, c, false)):toBe("mcp__h7__*")
		-- No subjects: a glob in parentheses never matches.
		expect(Match.first({ "mcp__h7__*(x)" }, c, false)):toBeNil()
	end)

	it("stays quick with many stars", function()
		-- Tried naively, this pattern takes billions of steps on 60 `a`s.
		local c = call("Bash", "run", { string.rep("a", 60) })
		expect(Match.first({ "Bash(*a*a*a*a*a*a*a*a*b)" }, c, false)):toBeNil()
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
