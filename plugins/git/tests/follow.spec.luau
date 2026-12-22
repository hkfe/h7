--!strict
local Follow = require("../src/follow")

describe("parse", function()
	it("reads what the jq program prints", function()
		local pr = Follow.parse(table.concat({
			"pr\t7\tOPEN\tMERGEABLE\thttps://x/pull/7",
			"check\tCheckRun\tbuild\tCOMPLETED\tFAILURE\thttps://x/actions/runs/1/job/2",
			"check\tStatusContext\tci/legacy\t\tERROR\thttps://ci/9",
			"comment\tc1\talice\ta\\tb\\\\c\\nd",
		}, "\n"))
		assert(pr)
		expect(pr.number):toBe(7)
		expect(pr.state):toBe("OPEN")
		expect(#pr.statusCheckRollup):toBe(2)
		expect(pr.comments[1].body):toBe("a\tb\\c\nd")
		local failing = Follow.failing(pr.statusCheckRollup)
		expect(#failing):toBe(2)
		expect(failing[1].Run):toBe("1")
		expect(failing[1].Job):toBe("2")
		expect(failing[2].Name):toBe("ci/legacy")
		expect(failing[2].Run):toBeNil()
	end)

	it("is nil for anything else", function()
		expect(Follow.parse("")):toBeNil()
		expect(Follow.parse("no pull requests found")):toBeNil()
	end)
end)

describe("check", function()
	local function open(checks: { any }?, comments: { any }?, mergeable: string?): any
		return {
			number = 3,
			state = "OPEN",
			url = "u",
			mergeable = mergeable or "MERGEABLE",
			statusCheckRollup = checks or {},
			comments = comments or {},
		}
	end
	local function run(conclusion: string, url: string?): any
		return { __typename = "CheckRun", name = "build", status = "COMPLETED", conclusion = conclusion, detailsUrl = url or "a" }
	end

	it("leaves cancelled and skipped checks alone", function()
		local report = Follow.check(open({ run("CANCELLED"), run("SKIPPED"), run("SUCCESS") }), Follow.fresh("b"))
		expect(report):toBeNil()
	end)

	it("reports a check that fails again in a new run", function()
		local report, seen = Follow.check(open({ run("FAILURE", "a") }), Follow.fresh("b"))
		expect(report and #report.Failing):toBe(1)
		report, seen = Follow.check(open({ run("SUCCESS", "b") }), seen)
		expect(report):toBeNil()
		report = Follow.check(open({ run("FAILURE", "c") }), seen)
		expect(report and #report.Failing):toBe(1)
	end)

	it("reports a conflict once, and again after it was resolved", function()
		local report, seen = Follow.check(open(nil, nil, "CONFLICTING"), Follow.fresh("b"))
		expect(report and report.Conflict):toBe(true)
		report, seen = Follow.check(open(nil, nil, "CONFLICTING"), seen)
		expect(report):toBeNil()
		report, seen = Follow.check(open(), seen)
		report = Follow.check(open(nil, nil, "CONFLICTING"), seen)
		expect(report and report.Conflict):toBe(true)
	end)

	it("marks a closed PR done", function()
		local pr = open()
		pr.state = "CLOSED"
		local report, seen = Follow.check(pr, Follow.fresh("b"))
		expect(report):toBeNil()
		expect(seen.done):toBe(true)
	end)

	it("sums up and titles a report", function()
		local report = {
			Pr = 212,
			Url = "",
			Failing = { { Name = "a", Key = "a" }, { Name = "b", Key = "b" } },
			Conflict = true,
			Comments = { { Author = "x", Body = "y" } },
		}
		expect(Follow.title(report)):toBe("git: PR #212 · 2 failing checks · merge conflict · 1 new comment")
	end)
end)

describe("tail", function()
	it("keeps the last lines", function()
		expect(Follow.tail("a\r\nb\nc\nd\n\n", 2)):toBe("c\nd")
		expect(Follow.tail("a", 5)):toBe("a")
	end)
end)
