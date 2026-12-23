local t = h7test

t.describe("hello", function()
  t.it("greets by name", function()
    t.expect(t.command("hello", "Sam")):to_equal({"Hello Sam"})
  end)

  t.it("greets without a name", function()
    t.expect(t.command("hello", "")):to_equal({"Hello there"})
  end)
end)
