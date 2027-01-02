describe("context", function()
	local h
	beforeEach(function()
		h = H7Test.new()
		h:Start()
	end)

	it("wakes a lazy provider on the first search and gives at most 50 choices", function()
		local found = h:Search("notes", "plan", "thread/t1")
		expect(#found):toBe(50)
		expect(found[1].Id):toBe("n1")
		expect(found[1].Label):toBe("plan 1")
		expect(string.find(found[1].Detail, "thread/t1", 1, true)):toBeTruthy()
		local woken = false
		for _, line in h:Log() do
			woken = woken or string.find(line, "context:notes", 1, true) ~= nil
		end
		expect(woken):toBe(true)
	end)

	it("fetches an item with the first kind and the id as its title", function()
		local item = h:Fetch("notes", "a1")
		expect(item.Source):toBe("shelf.notes")
		expect(item.Title):toBe("a1")
		expect(item.Kind):toBe("text")
		expect(item.Text):toBe("note a1")
		expect(item.Truncated):toBe(false)
	end)

	it("cuts an item at 64 KB and says it is truncated", function()
		local item = h:Fetch("notes", "big")
		expect(item.Kind):toBe("log")
		expect(#item.Text):toBe(65536)
		expect(item.Truncated):toBe(true)
	end)

	it("gives no results when the provider fails, and logs why", function()
		expect(#h:Search("broken", "x")):toBe(0)
		local said = false
		for _, line in h:Log() do
			said = said or string.find(line, "the index is gone", 1, true) ~= nil
		end
		expect(said):toBe(true)
		expect(function()
			h:Fetch("broken", "x")
		end):toThrow("h7/context_failed")
	end)

	it("times out a search at 1 s and a fetch at 5 s", function()
		expect(function()
			h:Search("slow", "x")
		end):toThrow("h7/context_timeout")
		expect(function()
			h:Fetch("slow", "x")
		end):toThrow("h7/context_timeout")
	end)

	it("fails for a source the plugin does not declare", function()
		expect(function()
			h:Search("ghost", "x")
		end):toThrow("h7/context_unknown_source")
	end)
end)
