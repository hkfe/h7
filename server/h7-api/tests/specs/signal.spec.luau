-- Signals (design spec 4.2), run by tests/signals.rs.
--
-- signal(name) gives the plugin's handle on a host signal. later(name, ...)
-- fires it as H7 does: the handlers are only queued. idle() runs what is
-- queued, and the tasks they start, until nothing is left. fire(name, ...)
-- is later then idle, as H7Test's Fire is.

describe("Connect", function()
	it("runs handlers after the firing code returns, in the order they connected", function()
		local seen = {}
		local s = signal("Spec.Order")
		s:Connect(function(x, y)
			table.insert(seen, "a" .. x .. y)
		end)
		s:Connect(function(x, y)
			table.insert(seen, "b" .. x .. y)
		end)
		later("Spec.Order", 1, 2)
		expect(#seen).toBe(0)
		idle()
		expect(seen).toEqual({ "a12", "b12" })
		fire("Spec.Order", 3, 4)
		expect(seen).toEqual({ "a12", "b12", "a34", "b34" })
	end)

	it("does not give the current firing to a handler connected during it", function()
		local seen = {}
		local s = signal("Spec.Late")
		s:Connect(function(x)
			table.insert(seen, "first" .. x)
			s:Connect(function(y)
				table.insert(seen, "late" .. y)
			end)
		end)
		fire("Spec.Late", 1)
		expect(seen).toEqual({ "first1" })
	end)

	it("needs a function", function()
		expect(function()
			signal("Spec.Bad"):Connect(42)
		end).toThrow()
	end)
end)

describe("Once", function()
	it("runs one time and then reads as disconnected", function()
		local count = 0
		local conn = signal("Spec.Once"):Once(function()
			count += 1
		end)
		expect(conn.Connected).toBe(true)
		later("Spec.Once")
		later("Spec.Once")
		expect(conn.Connected).toBe(false)
		idle()
		fire("Spec.Once")
		expect(count).toBe(1)
	end)
end)

describe("Disconnect", function()
	it("stops the handler and is harmless twice", function()
		local count = 0
		local conn = signal("Spec.Off"):Connect(function()
			count += 1
		end)
		fire("Spec.Off")
		conn:Disconnect()
		conn:Disconnect()
		expect(conn.Connected).toBe(false)
		fire("Spec.Off")
		expect(count).toBe(1)
	end)

	it("drops a delivery already queued", function()
		local count = 0
		local conn = signal("Spec.Queued"):Connect(function()
			count += 1
		end)
		later("Spec.Queued")
		conn:Disconnect()
		idle()
		expect(count).toBe(0)
	end)
end)

describe("idle", function()
	it("runs exactly 1024 slices without failing", function()
		local count = 0
		local s = signal("Spec.Many")
		for _ = 1, 1024 do
			s:Connect(function()
				count += 1
			end)
		end
		fire("Spec.Many")
		expect(count).toBe(1024)
	end)
end)

describe("Wait", function()
	it("parks the task until the signal fires, then returns its arguments", function()
		local got = {}
		signal("Spec.Start"):Connect(function()
			local a, b = signal("Spec.Done"):Wait()
			table.insert(got, a + b)
		end)
		fire("Spec.Start")
		expect(#got).toBe(0)
		fire("Spec.Done", 1, 2)
		expect(got).toEqual({ 3 })
		fire("Spec.Done", 5, 5)
		expect(got).toEqual({ 3 })
	end)

	it("resumes waiting tasks in the order they started waiting", function()
		local order = {}
		local go = signal("Spec.Go")
		signal("Spec.Two"):Connect(function(name)
			go:Wait()
			table.insert(order, name)
		end)
		fire("Spec.Two", "first")
		fire("Spec.Two", "second")
		fire("Spec.Go")
		expect(order).toEqual({ "first", "second" })
	end)

	it("yields through pcall and returns true and the arguments", function()
		local got = {}
		signal("Spec.PStart"):Connect(function()
			table.insert(got, { pcall(function()
				return signal("Spec.PDone"):Wait()
			end) })
		end)
		fire("Spec.PStart")
		expect(#got).toBe(0)
		fire("Spec.PDone", 1, 2)
		expect(got).toEqual({ { true, 1, 2 } })
	end)

	it("yields through xpcall and returns true and the arguments", function()
		local got = {}
		signal("Spec.XStart"):Connect(function()
			table.insert(got, { xpcall(function()
				return signal("Spec.XDone"):Wait()
			end, tostring) })
		end)
		fire("Spec.XStart")
		expect(#got).toBe(0)
		fire("Spec.XDone", "a", "b")
		expect(got).toEqual({ { true, "a", "b" } })
	end)

	it("fails outside a task", function()
		expect(function()
			signal("Spec.Main"):Wait()
		end).toThrow("h7/not_async")
	end)
end)
