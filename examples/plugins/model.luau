-- The model viewer: the chat's model on the hint line under the input, shortly
-- ("claude-opus-5-5" shows as "opus 5.5").
--
-- To use it, copy this file to %USERPROFILE%\.h7\scripts (or
-- <H7_HOME>\scripts). H7 itself shows no model: this script does.

-- "claude-opus-5-5[1m]" -> "opus 5.5", "claude-3-5-haiku-20241022" -> "haiku 3.5".
local function short(model: string?): string
  if not model or model == "" then
    return ""
  end
  local name = string.lower(model)
  name = (string.gsub(name, "%[.*%]$", ""))
  name = (string.gsub(name, "^claude%-", ""))
  name = (string.gsub(name, "%-%d%d%d%d%d%d%d%d$", ""))
  local family, version = string.match(name, "^(%a+)%-([%d%-]+)$")
  if not family then
    version, family = string.match(name, "^([%d%-]+)%-(%a+)$")
  end
  if family and version then
    return family .. " " .. (string.gsub(version, "%-", "."))
  end
  return name
end

local function show(ctx, model: string?)
  if not model and ctx.session then
    model = ctx.session:status().model
  end
  ctx.status(short(model))
end

h7.on("status", function(event, ctx)
  show(ctx, event.model)
end)

h7.on("started", function(event, ctx)
  show(ctx, event.model)
end)

h7.on("turn_ended", function(_, ctx)
  show(ctx, nil)
end)
