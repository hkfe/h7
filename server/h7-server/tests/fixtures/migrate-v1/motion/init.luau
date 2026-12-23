-- How H7 moves: the one place for timing, easing and named animations.
--
-- Other plugins use it as a module:
--
--   local motion = h7.require("motion")
--   ctx.status({ motion.span("⠋", "agent", "spinner"), " 2 agents" })
--   ctx.screen("saver", lines, { transition = motion.transition("dissolve", "generation") })
--
-- It also tells the TUI (`h7.motion`), which runs every animation on its
-- own frame clock: H7's own (the spinner, the home screen's light, the
-- composer's glow) and the ones plugins put on their spans. The TUI has
-- the same values built in until these come.
--
-- `motion.reduced = true` in config.toml turns every animation into a
-- still frame.
--
-- H7 installs this file as <h7-home>/scripts/motion/init.luau. To change
-- how H7 moves, edit it there: H7 never overwrites your edits
-- (`h7 plugin reset-defaults motion --force` brings the original back).

local motion = {}

motion.reduced = h7.config("motion.reduced") == true

-- Durations, in milliseconds.
motion.tokens = {
  instant = 0,
  fast = 120,
  normal = 240,
  slow = 480,
  -- a spinner's frame
  step = 80,
  -- the screensaver's generations
  generation = 330,
  -- how often live views (the agents dashboard) refresh
  refresh = 1000,
  -- a pulse's cycle
  pulse = 1200,
  -- the home screen's light: one crossing, then a rest
  sweep = 2200,
  rest = 3800,
}

-- Easing curves: cubic Bezier control points {x1, y1, x2, y2}, as in CSS.
motion.easings = {
  linear = { 0, 0, 1, 1 },
  -- most movement: quick to start, gentle to settle
  standard = { 0.4, 0, 0.2, 1 },
  -- things arriving
  enter = { 0, 0, 0.2, 1 },
  -- things leaving
  exit = { 0.4, 0, 1, 1 },
  -- loops that breathe
  sine = { 0.37, 0, 0.63, 1 },
}

-- Spinner frames; every glyph is one Cascadia Mono has.
motion.spinners = {
  braille = { "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏" },
  dots = { "⠁", "⠂", "⠄", "⡀", "⢀", "⠠", "⠐", "⠈" },
  line = { "-", "\\", "|", "/" },
  twinkle = { "·", "+", "×", "*", "×", "+" },
}

-- Named animations. `kind`: spin, pulse, sweep, fade or tween (see the
-- spec's plugin UI pieces); `ms` is one cycle, or one frame for a spin.
local t = motion.tokens
motion.presets = {
  spinner = { kind = "spin", frames = motion.spinners.braille, ms = t.step },
  spinner_dots = { kind = "spin", frames = motion.spinners.dots, ms = t.step },
  spinner_line = { kind = "spin", frames = motion.spinners.line, ms = t.step * 1.5 },
  twinkle = { kind = "spin", frames = motion.spinners.twinkle, ms = t.fast },
  -- the working spinner's colour, breathing towards gold
  flicker = { kind = "pulse", ms = 720, to = "gold", ease = "sine" },
  pulse = { kind = "pulse", ms = t.pulse, to = "gold", ease = "sine", strength = 0.7 },
  -- the home screen's wordmark: a soft light crosses it, then rests
  ember_sweep = {
    kind = "sweep", ms = t.sweep, delay_ms = t.rest, ease = "sine",
    to = "forge_light", width = 4, strength = 0.9,
  },
  -- the composer's top edge while a turn runs, and fainter while only agents do
  bead = { kind = "sweep", ms = 4000, to = "accent", width = 12 },
  bead_idle = { kind = "sweep", ms = 8500, to = "accent", width = 12, strength = 0.42 },
  fade_in = { kind = "fade", ms = t.normal, ease = "enter" },
  fade_out = { kind = "fade", ms = t.normal, ease = "exit", to = "bg" },
  tween = { kind = "tween", ms = t.normal, ease = "standard" },
}

-- A token's milliseconds; a number is itself.
function motion.ms(token: any): number
  if type(token) == "number" then
    return token
  end
  return motion.tokens[token] or motion.tokens.normal
end

local function copy(into, from)
  if from then
    for k, v in from do
      into[k] = v
    end
  end
  return into
end

-- Preset `name` with `overrides`, ready for a span's `anim`. `ms` and
-- `delay_ms` may be token names.
function motion.anim(name: string, overrides: any?)
  local preset = motion.presets[name]
  assert(preset, "motion: no preset " .. tostring(name))
  local anim = copy(copy({}, preset), overrides)
  anim.ms = if anim.ms then motion.ms(anim.ms) else nil
  anim.delay_ms = if anim.delay_ms then motion.ms(anim.delay_ms) else nil
  return anim
end

-- A span that moves: `motion.span("⠋", "agent", "spinner")`.
function motion.span(text: string, fg: string?, name: string, overrides: any?)
  return { text = text, fg = fg, anim = motion.anim(name, overrides) }
end

-- A style that moves, for `ctx.label` and the like.
function motion.style(name: string, overrides: any?)
  return { anim = motion.anim(name, overrides) }
end

-- A screen's or popup's `transition`: "fade" or "dissolve", over a token.
function motion.transition(kind: string, token: any?, opts: any?)
  return copy({ kind = kind, ms = motion.ms(token or "normal"), ease = "standard" }, opts)
end

-- An easing's value at `x` (0 to 1), for plugins that work out a frame
-- themselves.
function motion.ease(name: string, x: number): number
  local c = motion.easings[name] or motion.easings.standard
  local x1, y1, x2, y2 = c[1], c[2], c[3], c[4]
  if x <= 0 or x >= 1 or (x1 == y1 and x2 == y2) then
    return math.clamp(x, 0, 1)
  end
  local function at(a, b, s)
    return 3 * a * s * (1 - s) ^ 2 + 3 * b * s * s * (1 - s) + s ^ 3
  end
  -- find s where the curve's x is `x`, by bisection
  local lo, hi = 0, 1
  for _ = 1, 24 do
    local mid = (lo + hi) / 2
    if at(x1, x2, mid) < x then
      lo = mid
    else
      hi = mid
    end
  end
  return at(y1, y2, (lo + hi) / 2)
end

h7.motion({
  tokens = motion.tokens,
  easings = motion.easings,
  presets = motion.presets,
  reduced = motion.reduced,
  fps = 60,
})

return motion
