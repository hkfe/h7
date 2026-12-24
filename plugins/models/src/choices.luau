--!strict
-- The lists /model and /mode offer, from the thread's backend.

local M = {}

-- The first row of the effort list: leave it to the CLI.
local DEFAULT_EFFORT: Choice = {
	Id = "default",
	Label = "default",
	Description = "What the CLI picks for the model",
}
M.DEFAULT_EFFORT = DEFAULT_EFFORT

-- The first row of the model list: leave it to the agent.
local DEFAULT_MODEL: Choice = {
	Id = "default",
	Label = "default",
	Description = "The agent's own default",
}
M.DEFAULT_MODEL = DEFAULT_MODEL

-- What each effort means, for an effort the backend gives no words.
local EFFORT_ABOUT: { [string]: string } = {
	low = "Quick answers, little thinking",
	medium = "Some thinking, for everyday tasks",
	high = "Thinks it through",
	xhigh = "Thinks hard, for tricky problems",
	max = "Thinks as long as it needs",
}

-- The models the backend lists, after `default`; none when it lists none.
function M.models(info: BackendInfo): { Choice }
	if #info.Models == 0 then
		return {}
	end
	local out = { DEFAULT_MODEL }
	for _, choice in info.Models do
		if choice.Id ~= "default" then
			table.insert(out, choice)
		end
	end
	return out
end

-- The efforts the backend lists, after `default`.
function M.efforts(info: BackendInfo): { Choice }
	local out = { DEFAULT_EFFORT }
	for _, choice in info.Efforts do
		if choice.Id ~= "default" then
			if choice.Description == "" and EFFORT_ABOUT[choice.Id] then
				choice = table.clone(choice)
				choice.Description = EFFORT_ABOUT[choice.Id]
			end
			table.insert(out, choice)
		end
	end
	return out
end

-- The choice in `list` that `id` names, ignoring case, else nil.
function M.find(list: { Choice }, id: string): Choice?
	local lower = string.lower(id)
	for _, choice in list do
		if string.lower(choice.Id) == lower then
			return choice
		end
	end
	return nil
end

function M.ids(list: { Choice }): string
	local out = {}
	for _, choice in list do
		table.insert(out, choice.Id)
	end
	return table.concat(out, ", ")
end

return M
