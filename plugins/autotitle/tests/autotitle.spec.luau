local t = h7test

t.describe("autotitle", function()
  t.it("leaves events outside a thread alone", function()
    t.expect(t.event({ type = "user", text = "Fix the login bug" })):to_equal({})
    t.expect(t.event({ type = "text", text = "Looking at it now." })):to_equal({})
  end)
end)
