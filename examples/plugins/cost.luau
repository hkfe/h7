-- What the chat has cost so far, on the hint line under the input, as the CLI counts it.
--
-- To use it, copy this file to %USERPROFILE%\.h7\scripts (or
-- <H7_HOME>\scripts).

h7.on("turn_ended", function(event, ctx)
  if (event.cost_usd or 0) > 0 then
    ctx.status(string.format("$%.2f", event.cost_usd), { fg = "dim" })
  end
end)
