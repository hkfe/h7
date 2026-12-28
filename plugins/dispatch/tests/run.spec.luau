--!strict
local Run = require("../src/run")

local function entry(kind: string, data: { [string]: any }): Run.Entry
	return { seq = 1, kind = kind, data = data }
end

local function same(text: string): string
	return text
end

describe("the agent's run", function()
	it("counts tools, commands, tests and errors", function()
		local run = Run.new(12, 5000)
		Run.apply(
			run,
			entry("thread.tool_call", { id = "a", name = "Bash", input_json = "{\"command\":\"cargo test -p x\"}" }),
			same
		)
		Run.apply(run, entry("thread.tool_result", { id = "a", output = "1 failed", is_error = true }), same)
		Run.apply(
			run,
			entry("thread.tool_call", { id = "b", name = "Read", input_json = "{\"file_path\":\"src/a.rs\"}" }),
			same
		)
		Run.apply(run, entry("thread.tool_result", { id = "b", output = "ok", is_error = false }), same)
		Run.apply(run, entry("thread.notice", { level = "warn", text = "slow" }), same)
		Run.apply(
			run,
			entry("thread.turn_ended", {
				usage = { input_tokens = 10, output_tokens = 4, cache_read_tokens = 2, cache_write_tokens = 1 },
				cost_usd = 0.5,
			}),
			same
		)
		expect(run.tools.Bash):toBe(1)
		expect(run.tools.Read):toBe(1)
		expect(#run.commands):toBe(1)
		expect(run.commands[1].failed):toBe(true)
		expect(#run.tests):toBe(1)
		expect(#run.errors):toBe(2)
		expect(run.errors[1]):toBe("Bash: 1 failed")
		expect(run.usage.input_tokens):toBe(10)
		expect(run.cost):toBe(0.5)
		local info = Run.info(run, { version = "0.6.0" })
		expect(info.branch):toBe("dispatch/12")
		expect(info.started):toBe(5)
		expect(info.usage.cache_creation_input_tokens):toBe(1)
	end)

	it("scrubs what goes public", function()
		local run = Run.new(1, 0)
		Run.apply(
			run,
			entry("thread.tool_call", { id = "a", name = "Bash", input_json = "{\"command\":\"cat secret\"}" }),
			function(text: string): string
				return (string.gsub(text, "secret", "<x>"))
			end
		)
		expect(run.commands[1].text):toBe("cat <x>")
	end)
end)

describe("events", function()
	it("are what the issue lists", function()
		local call = Run.event(entry("thread.tool_call", { name = "Edit", input_json = "{\"path\":\"a.txt\"}" }))
		assert(call)
		expect(call.kind):toBe("tool_call")
		expect(call.target):toBe("a.txt")
		expect(Run.event(entry("thread.tool_result", { is_error = false }))):toBeNil()
		local failed = Run.event(entry("thread.tool_result", { is_error = true, output = "boom" }))
		assert(failed)
		expect(failed.kind):toBe("tool_error")
		expect(Run.event(entry("thread.text", { text = "hi" }))):toBeNil()
	end)
end)
