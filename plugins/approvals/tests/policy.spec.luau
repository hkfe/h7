--!strict
-- The push rule: git push is denied while the thread's last test run
-- failed, with the setting on. The thread's log comes from h:Emit and the
-- calls from h:Hook, as Claude and Codex give them.
local Policy = require("../src/policy")

local T1 = "h7://you/laptop/thread/t1"
local T2 = "h7://you/laptop/thread/t2"

-- A fake H7 with no rules kept, the setting as given.
local function world(on: boolean): any
	local h = H7Test.new()
	h:Stub("Approvals", "ListRules", {})
	if on then
		h:SetSetting("deny_push_after_failed_tests", true)
	end
	h:Start()
	return h
end

-- A run call's view, as every backend gives it.
local function runView(command: string): { [string]: any }
	return { Kind = "run", Verb = "Run", Target = command, Summary = "Run " .. command, Command = command, Paths = {} }
end

-- One run call as tool_call and tool_result entries.
local function ran(h: any, thread: string, id: string, command: string, failed: boolean)
	local view = runView(command)
	h:Emit(thread, "tool_call", { Id = id, Name = "Bash", InputJson = "{}", View = view })
	h:Emit(thread, "tool_result", { Id = id, Output = if failed then "1 failed" else "ok", IsError = failed })
end

-- A push as Claude's PreToolUse gives it.
local function claudePush(thread: string): { [string]: any }
	return {
		Thread = thread,
		Turn = 2,
		Kind = "run",
		View = runView("git push origin main"),
		Tool = "Bash",
		InputJson = '{"command":"git push origin main","description":"Push"}',
		Backend = "claude",
	}
end

-- A push as Codex's command approval gives it: a shell-wrapped command.
local function codexPush(thread: string): { [string]: any }
	local command = "/bin/bash -lc 'git add -A && git push'"
	return {
		Thread = thread,
		Turn = 2,
		Kind = "run",
		View = runView(command),
		Tool = "Bash",
		InputJson = '{"command":"/bin/bash -lc \'git add -A && git push\'","cwd":"/work","reason":null}',
		Backend = "codex",
	}
end

local function denied(v: any): boolean
	return type(v) == "table" and type(v.Deny) == "string"
end

describe("the push rule", function()
	it("denies a push after a failing test run, on Claude and Codex", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo test -p h7", true)
		local v = h:Hook("tool.check", claudePush(T1))
		expect(denied(v)):toBe(true)
		expect(string.find(v.Deny, "(cargo test -p h7)", 1, true)).never:toBeNil()
		expect(denied(h:Hook("tool.check", codexPush(T1)))):toBe(true)
	end)

	it("reads a Codex test run through its shell wrapper", function()
		local h = world(true)
		ran(h, T1, "c1", "/bin/bash -lc 'npm test'", true)
		expect(denied(h:Hook("tool.check", codexPush(T1)))):toBe(true)
	end)

	it("passes a push after a passing test run", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo test", true)
		ran(h, T1, "c2", "cargo test", false)
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
		expect(h:Hook("tool.check", codexPush(T1))):toBe("pass")
	end)

	it("passes a push with no test run, or in another thread", function()
		local h = world(true)
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
		ran(h, T2, "c1", "pytest -q", true)
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
		expect(denied(h:Hook("tool.check", claudePush(T2)))):toBe(true)
	end)

	it("does not count a command that is not a test run", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo build", true)
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
	end)

	it("passes every push while the setting is off", function()
		local h = world(false)
		ran(h, T1, "c1", "go test ./...", true)
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
		expect(h:Hook("tool.check", codexPush(T1))):toBe("pass")
	end)

	it("passes other calls after a failing test run", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo test", true)
		local status = claudePush(T1)
		status.View.Command = "git status"
		expect(h:Hook("tool.check", status)):toBe("pass")
		local edit = claudePush(T1)
		edit.Kind = "edit"
		expect(h:Hook("tool.check", edit)):toBe("pass")
	end)

	it("does not count a test run the person declined", function()
		local h = world(true)
		local view = runView("cargo test")
		h:Emit(T1, "tool_call", { Id = "c1", Name = "Bash", InputJson = "{}", View = view })
		h:Emit(
			T1,
			"approval_needed",
			{ RequestId = "r1", Tool = "Bash", InputJson = "{}", ToolUseId = "c1", View = view }
		)
		h:Emit(T1, "approval", { RequestId = "r1", Decision = "deny", Reason = "not now" })
		h:Emit(T1, "tool_result", { Id = "c1", Output = "declined", IsError = true })
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
		expect(h:Hook("tool.check", codexPush(T1))):toBe("pass")
	end)

	it("counts a test run the person allowed that then failed", function()
		local h = world(true)
		local view = runView("cargo test")
		h:Emit(T1, "tool_call", { Id = "c1", Name = "Bash", InputJson = "{}", View = view })
		h:Emit(
			T1,
			"approval_needed",
			{ RequestId = "r1", Tool = "Bash", InputJson = "{}", ToolUseId = "c1", View = view }
		)
		h:Emit(T1, "approval", { RequestId = "r1", Decision = "allow" })
		h:Emit(T1, "tool_result", { Id = "c1", Output = "1 failed", IsError = true })
		expect(denied(h:Hook("tool.check", claudePush(T1)))):toBe(true)
	end)

	it("does not count a test run whose approval was cancelled", function()
		local h = world(true)
		local view = runView("npm test")
		h:Emit(T1, "tool_call", { Id = "c1", Name = "Bash", InputJson = "{}", View = view })
		h:Emit(
			T1,
			"approval_needed",
			{ RequestId = "r1", Tool = "Bash", InputJson = "{}", ToolUseId = "c1", View = view }
		)
		h:Emit(T1, "approval_cancelled", { RequestId = "r1" })
		h:Emit(T1, "tool_result", { Id = "c1", Output = "cancelled", IsError = true })
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
	end)

	it("forgets a failed test run a stop cut short", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo test", true)
		h:Emit(T1, "turn_ended", { Status = "interrupted" })
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
	end)

	it("keeps a failed test run when the turn ends or stops later", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo test", true)
		h:Emit(T1, "turn_ended", { Status = "completed" })
		expect(denied(h:Hook("tool.check", claudePush(T1)))):toBe(true)
		ran(h, T2, "c2", "cargo test", true)
		ran(h, T2, "c3", "ls", false)
		h:Emit(T2, "turn_ended", { Status = "interrupted" })
		expect(denied(h:Hook("tool.check", claudePush(T2)))):toBe(true)
	end)

	it("forgets a closed thread", function()
		local h = world(true)
		ran(h, T1, "c1", "cargo test", true)
		h:Emit(T1, "closed", { Reason = "done" })
		expect(h:Hook("tool.check", claudePush(T1))):toBe("pass")
	end)
end)

describe("the push rule's parts", function()
	it("unwraps shells and splits compound commands", function()
		expect(Policy.unwrap("bash -lc 'cargo test'")):toBe("cargo test")
		expect(Policy.unwrap('pwsh -NoProfile -Command "npm test"')):toBe("npm test")
		expect(Policy.unwrap("cmd /c go test ./...")):toBe("go test ./...")
		expect(Policy.unwrap("cargo test")):toBe("cargo test")
		expect(Policy.unwrap("bash -l -c 'git push'")):toBe("git push")
		expect(Policy.unwrap("/bin/bash --login -c 'git push'")):toBe("git push")
		local ps = "'C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe' -Command 'git push'"
		expect(Policy.unwrap(ps)):toBe("git push")
		expect(Policy.unwrap('"C:/Program Files/PowerShell/7/pwsh.exe" -NoProfile -Command "cargo test"')):toBe(
			"cargo test"
		)
		expect(Policy.isPush('"C:/Program Files/PowerShell/7/pwsh.exe" -Command "git push"')):toBe(true)
		local parts = Policy.parts("cd app && RUST_LOG=1 cargo test; git push")
		expect(#parts):toBe(3)
		expect(parts[2]):toBe("cargo test")
	end)

	it("knows test runs and pushes by the start of a part", function()
		expect(Policy.isTest("cargo test")):toBe(true)
		expect(Policy.isTest("cargo build && cargo test -q")):toBe(true)
		expect(Policy.isTest("python -m pytest tests")):toBe(true)
		expect(Policy.isTest("cargo tests")):toBe(false)
		expect(Policy.isTest("echo cargo test")):toBe(false)
		expect(Policy.isPush("git push")):toBe(true)
		expect(Policy.isPush("git pushd")):toBe(false)
		expect(Policy.isPush("echo git push")):toBe(false)
	end)

	it("never answers anything but pass, ask or deny", function()
		local t = Policy.new()
		Policy.called(t, T1, "c1", "cargo test")
		Policy.finished(t, T1, "c1", true)
		local calls: { Policy.Check } = {
			{ Thread = T1, Kind = "run", View = { Command = "git push" } },
			{ Thread = T1, Kind = "run", View = { Command = "ls" } },
			{ Thread = T1, Kind = "run", View = nil },
			{ Thread = T1, Kind = "edit", View = { Command = nil } },
			{ Thread = T2, Kind = "run", View = { Command = "git push" } },
		}
		for _, on in { true, false } do
			for _, req in calls do
				-- Typed: Policy.check returns a Verdict, which the
				-- type checker holds to these three shapes.
				local v: Policy.Verdict = Policy.check(t, req, on)
				if type(v) == "table" then
					expect(type(v.Deny)):toBe("string")
				else
					expect(v == "pass" or v == "ask"):toBe(true)
				end
			end
		end
	end)
end)
