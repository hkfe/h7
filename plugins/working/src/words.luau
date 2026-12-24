--!strict
-- The working words and their pace, from the settings.

local M = {}

M.WORDS = {
	"Pondering",
	"Mulling",
	"Noodling",
	"Brewing",
	"Tinkering",
	"Puzzling",
	"Scheming",
	"Musing",
	"Percolating",
	"Cogitating",
	"Ruminating",
	"Simmering",
	"Conjuring",
	"Untangling",
	"Forging",
	"Hammering",
	"Kindling",
	"Smelting",
	"Whittling",
	"Sketching",
	"Divining",
	"Hatching",
	"Stewing",
	"Marinating",
}

export type Options = { Words: { string }, EveryMs: number? }

--- `words` in place of the built-in list (when set), `extra` after them,
--- and a new word every `every` seconds (none above 0: one a turn).
function M.options(words: { string }?, extra: { string }, every: number): Options
	local out = if words ~= nil then table.clone(words) else table.clone(M.WORDS)
	for _, word in extra do
		table.insert(out, word)
	end
	return {
		Words = out,
		EveryMs = if every > 0 then math.floor(every * 1000) else nil,
	}
end

return M
