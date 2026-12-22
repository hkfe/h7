--!strict
-- The words and the arithmetic of a note, kept apart so tests can check
-- them without H7.

local M = {}

--- "22:00-08:00" as minutes after midnight, or nil.
function M.parseQuiet(spec: string?): (number?, number?)
	if spec == nil then
		return nil, nil
	end
	local h1, m1, h2, m2 = string.match(spec, "^%s*(%d%d?):(%d%d)%s*%-%s*(%d%d?):(%d%d)%s*$")
	if not h1 or not m1 or not h2 or not m2 then
		return nil, nil
	end
	local hf, mf = (tonumber(h1) :: number), (tonumber(m1) :: number)
	local ht, mt = (tonumber(h2) :: number), (tonumber(m2) :: number)
	local from, to = hf * 60 + mf, ht * 60 + mt
	if from >= 24 * 60 or to >= 24 * 60 or mf >= 60 or mt >= 60 then
		return nil, nil
	end
	return from, to
end

--- Whether minute `minute` of the day falls in quiet hours `spec`.
function M.quietAt(spec: string?, minute: number): boolean
	local from, to = M.parseQuiet(spec)
	if from == nil or to == nil or from == to then
		return false
	end
	if from < to then
		return minute >= from and minute < to
	end
	return minute >= from or minute < to
end

--- At most `max` characters of `text`, never a broken one.
function M.cut(text: string, max: number): string
	local n = utf8.len(text)
	if n == nil then
		-- Not UTF-8: keep the ASCII start only.
		text = string.match(text, "^[\1-\127]*") or ""
		n = #text
	end
	if (n :: number) <= max then
		return text
	end
	local stop = utf8.offset(text, max) or (#text + 1)
	return string.sub(text, 1, stop - 1) .. "…"
end

--- The first line of `text`, at most `max` characters.
function M.firstLine(text: string, max: number): string
	return M.cut(string.match(text, "^%s*([^\r\n]*)") or "", max)
end

--- The last part of a path.
function M.folder(path: string): string
	return string.match(path, "([^/\\]+)[/\\]*$") or path
end

--- "42s", "1m 12s", "2h 5m".
function M.took(ms: number): string
	local s = math.floor(ms / 1000)
	if s < 60 then
		return s .. "s"
	end
	local m = math.floor(s / 60)
	if m < 60 then
		return m .. "m " .. (s % 60) .. "s"
	end
	return math.floor(m / 60) .. "h " .. (m % 60) .. "m"
end

return M
