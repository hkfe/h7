local t = h7test

t.it("different", function() t.expect(17).to_equal(42) end)
t.it("pattern", function() t.expect("abc"):to_match("^%d+$") end)
t.it("present", function() t.expect(false):to_be_nil() end)
t.it("false", function() t.expect(false):to_be_truthy() end)
t.it("nested", function() t.expect({{a = 1}}):to_equal({{a = 1, b = 2}}) end)
t.it("error", function()
  h7.spawn(function() end):await()
  error("boom")
end)
t.it("still runs", function() t.expect(0):to_be_truthy() end)
