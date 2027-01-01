--!strict
-- The working words.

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
	"Yak-shaving",
	"Ideating",
	"Developing",
	"Creating",
	"Establishing",
}

--- `words` in place of the built-in list (when set), then `extra`.
function M.list(words: { string }?, extra: { string }): { string }
	local out = if words ~= nil then table.clone(words) else table.clone(M.WORDS)
	for _, word in extra do
		table.insert(out, word)
	end
	return out
end

return M
