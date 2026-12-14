-- How full the chat's context is, on the hint line under the input: "12% context", yellow
-- from half full and red from 80%.
--
-- To use it, copy this file to %USERPROFILE%\.h7\scripts (or
-- <H7_HOME>\scripts).

h7.on("turn_ended", function(event, ctx)
  local window = event.context_window or 0
  if window <= 0 then
    return
  end
  local used = math.min(event.context_used or 0, window)
  local percent = math.floor(used * 100 / window + 0.5)
  local fg = if percent >= 80 then "red" elseif percent >= 50 then "yellow" else "dim"
  ctx.status(percent .. "% context", { fg = fg })
end)
