local Fmt = {}

function Fmt.rows(rows: { any }): string
	local first = if rows[1] then rows[1].Model else "none"
	return string.format("%d rows, first %s", #rows, first)
end

return Fmt
