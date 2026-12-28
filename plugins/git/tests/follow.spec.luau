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
		return {
			__typename = "CheckRun",
			name = "build",
			status = "COMPLETED",
			conclusion = conclusion,
			detailsUrl = url or "a",
		}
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
		local report: Follow.Report = {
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

describe("merge", function()
	local function report(over: { [string]: any }): Follow.Report
		local r: { [string]: any } = { Pr = 3, Url = "u", Failing = {}, Conflict = false, Comments = {} }
		for k, v in over do
			r[k] = v
		end
		return (r :: any) :: Follow.Report
	end
	local build = { Name = "build", Key = "build a" }
	local lint = { Name = "lint", Key = "lint a" }

	it("keeps an unsent failure that still fails, and adds what is new", function()
		local seen = Follow.fresh("b")
		seen.pr, seen.checks = 3, { "build a" }
		local old = report({ Failing = { build } })
		local new = report({ Comments = { { Author = "x", Body = "y" } } })
		local both = Follow.merge(old, new, seen)
		expect(#both.Failing):toBe(1)
		expect(both.Failing[1].Name):toBe("build")
		expect(#both.Comments):toBe(1)
		expect(Follow.summary(both)):toBe("1 failing check · 1 new comment")
	end)

	it("drops what no longer holds, and does not say a check twice", function()
		local seen = Follow.fresh("b")
		seen.pr, seen.checks, seen.conflict = 3, { "lint a" }, false
		local old = report({ Failing = { build, lint }, Conflict = true, Comments = { { Author = "x", Body = "y" } } })
		local new = report({ Failing = { lint }, Comments = { { Author = "x", Body = "y" } } })
		local both = Follow.merge(old, new, seen)
		expect(#both.Failing):toBe(1)
		expect(both.Failing[1].Name):toBe("lint")
		expect(both.Conflict):toBe(false)
		expect(#both.Comments):toBe(1)
	end)

	it("lets a report on another PR replace it", function()
		local seen = Follow.fresh("b")
		seen.pr, seen.checks = 4, { "build a" }
		local new = report({ Pr = 4 })
		expect(#Follow.merge(report({ Failing = { build } }), new, seen).Failing):toBe(0)
	end)
end)

describe("cut", function()
	it("leaves a short text alone", function()
		expect(Follow.cut("abc", 3)):toBe("abc")
	end)

	it("cuts at a character boundary", function()
		-- "é" is two bytes: cutting at 2 bytes keeps "a" alone.
		expect(Follow.cut("aéb", 2)):toBe("a\n(cut)")
		expect(Follow.cut("aéb", 3)):toBe("aé\n(cut)")
		expect(utf8.len(Follow.cut(string.rep("€", 100), 50))).never:toBeNil()
	end)
end)

describe("the head branch", function()
	it("is the sixth field of the pr line", function()
		local pr = Follow.parse("pr\t7\tOPEN\tMERGEABLE\thttps://x/pull/7\tfeature/login")
		assert(pr)
		expect(pr.headRefName):toBe("feature/login")
	end)
end)

describe("encode", function()
	it("keeps what was seen", function()
		local seen: Follow.Seen = {
			branch = "feat/a\tb",
			pr = 12,
			done = true,
			checks = { "build https://x/1", "lint\\n" },
			comments = { "c1", "c2" },
			conflict = true,
		}
		local back = Follow.decode(Follow.encode(seen))
		assert(back)
		expect(back.branch):toBe("feat/a\tb")
		expect(back.pr):toBe(12)
		expect(back.done):toBe(true)
		expect(back.conflict):toBe(true)
		expect(#back.checks):toBe(2)
		expect(back.checks[2]):toBe("lint\\n")
		expect(back.comments[2]):toBe("c2")
	end)

	it("keeps a fresh thread", function()
		local back = Follow.decode(Follow.encode(Follow.fresh("main")))
		assert(back)
		expect(back.branch):toBe("main")
		expect(back.done):toBe(false)
		expect(#back.checks):toBe(0)
	end)

	it("is nil for anything else", function()
		expect(Follow.decode("")):toBeNil()
		expect(Follow.decode("not this")):toBeNil()
	end)
end)
