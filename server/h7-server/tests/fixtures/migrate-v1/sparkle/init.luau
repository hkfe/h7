-- sparkle: text that glints, for other plugins. It adds no command of
-- its own:
--
--   local sparkle = h7.require("sparkle")
--   ctx.notify(...)                -- plain text, or
--   lines = { sparkle.line("well done") }
--
-- With `motion.reduced = true` in config.toml nothing moves.

local motion = h7.require("motion")
local palette = h7.require("sparkle/palette")

local sparkle = {}

-- A list of spans: `text` breathing towards gold.
function sparkle.line(text: string, fg: string?)
  local colour = fg or palette.text
  if motion.reduced then
    return { { text = text, fg = colour } }
  end
  return { motion.span(text, colour, "pulse", { to = palette.glint }) }
end

-- One twinkling star.
function sparkle.star()
  if motion.reduced then
    return { text = "*", fg = palette.glint }
  end
  return motion.span("*", palette.glint, "twinkle")
end

return sparkle
