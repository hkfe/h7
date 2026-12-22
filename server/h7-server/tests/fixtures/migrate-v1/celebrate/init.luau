-- /celebrate <what>: a popup that sparkles, until any key.

local motion = h7.require("motion")
local sparkle = h7.require("sparkle")

local function close_on_key(key, ctx)
  if key ~= "tick" then
    ctx.close("celebrate")
  end
end

h7.command("celebrate", "Celebrate something: /celebrate <what>", function(args, ctx)
  local what = if args == "" then "nice work" else args
  local line = { sparkle.star(), { text = "  " } }
  for _, span in sparkle.line(what) do
    table.insert(line, span)
  end
  table.insert(line, { text = "  " })
  table.insert(line, sparkle.star())
  ctx.popup("celebrate", {
    title = "celebrate",
    footer = "any key closes",
    lines = { line },
    transition = motion.transition("fade", "fast"),
  }, close_on_key)
end)
