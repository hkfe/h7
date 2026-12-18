local t = h7test
local collected = false

t.describe("greet", function()
  t.it("shows messages", function()
    t.expect(collected):to_be_truthy()
    t.expect(t.command("greet", "Sam")):to_equal({"Hello Sam"})
    t.expect(t.event({kind = "text", data = {text = "Hi"}})):to_equal({"Hi"})
    t.expect(t.ui()):to_equal({
      {kind = "notice", text = "Hello Sam"},
      {kind = "notice", text = "Hi"},
      {kind = "panel"},
    })
  end)

  t.describe("tasks", function()
    t.it("waits", function()
      local future = h7.spawn(function() return "Ada" end)
      local name, err = future:await()
      t.expect(err):to_be_nil()
      t.expect(t.command("greet", name)[1]).to_match("^Hello A%a+$")
    end)
  end)

  t.it("runs timers", function()
    local n = #t.ui()
    t.expect(t.command("start")):to_equal({})
    t.clock:advance(5000)
    t.expect(t.ui()[n + 1].text):to_equal("once")
    t.expect(t.ui()[n + 2]):to_be_nil()
    t.clock:advance(5000)
    t.expect(t.ui()[n + 2].text):to_equal("tick")
    t.clock:advance(10000)
    t.expect(t.ui()[n + 3].text):to_equal("tick")
    t.expect(#t.ui()):to_equal(n + 3)
  end)
end)

collected = true
