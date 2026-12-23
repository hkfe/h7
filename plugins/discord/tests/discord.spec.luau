local t = h7test

-- The cards the plugin sends (false for a clear), and the threads it sees.
local sent = {}
local threads = {}
h7.presence.set = function(activity)
  table.insert(sent, activity)
end
h7.presence.clear = function()
  table.insert(sent, false)
end
h7.sessions = function()
  return threads
end

local function card_for(action)
  threads = { { session_id = "s1", busy = true, action = action, attached_clients = 1 } }
  t.event({ kind = "tool_call", data = {} })
  return sent[#sent]
end

t.describe("discord", function()
  t.it("says a command runs Bash, as H7 0.5.0 says it and as older H7 did", function()
    t.expect(card_for("Run cargo test").state):to_equal("Running Bash")
    t.expect(card_for("Bash cargo test").state):to_equal("Running Bash")
  end)

  t.it("names no file or program unless show_action is on", function()
    t.expect(card_for("Edit src/lib.rs").state):to_equal("Running Edit")
  end)

  t.it("clears the card when nothing works or shows", function()
    threads = {}
    t.event({ kind = "turn_ended", data = {} })
    t.expect(sent[#sent]):to_equal(false)
  end)
end)
