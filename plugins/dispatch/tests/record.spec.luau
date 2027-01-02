--!strict
local Record = require("../src/record")

describe("record", function()
	it("keeps a dispatch through the store", function()
		local r: Record.Record = {
			number = 12,
			title = "Crash\ton resume\\n",
			repo = "hkfe/h7",
			url = "https://github.com/hkfe/h7/issues/12",
			state = "running",
			session = "h7://you/laptop/thread/t9",
			origin = "h7://you/laptop/thread/t1",
			folder = "/work/h7",
			at = 1700000000000,
		}
		local back = Record.decode(Record.encode(r))
		assert(back)
		expect(back.number):toBe(12)
		expect(back.title):toBe("Crash\ton resume\\n")
		expect(back.url):toBe(r.url)
		expect(back.session):toBe(r.session)
		expect(back.folder):toBe("/work/h7")
		expect(back.pr):toBeNil()
		expect(back.at):toBe(1700000000000)
	end)

	it("is nil for anything else", function()
		expect(Record.decode("")):toBeNil()
		expect(Record.decode("number\t3")):toBeNil()
	end)
end)
