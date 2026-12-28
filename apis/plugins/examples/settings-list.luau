--!strict
-- A list setting drawn as settings_form.rs draws it. discord's model_images
-- is a unique list of labelled enum items, so it is a multi-choice of
-- Opus, Sonnet and Haiku; any other list is a text list.
local Plugins = h7:GetService("Plugins")

local form: ReadValue<SettingsForm> = Plugins:SettingsOf("discord")

local function summary(field: SettingField): string
	local item = field.Item
	if field.Type == "list" and item and item.Type == "enum" then
		local labels: { string } = {}
		if item.Choices then
			for _, choice in item.Choices do
				table.insert(labels, choice.Label)
			end
		end
		local how = if field.Unique then "any of " else "from, repeats allowed, "
		return how .. table.concat(labels, ", ")
	elseif field.Type == "list" then
		local most = if field.MaxItems then " of at most " .. tostring(field.MaxItems) else ""
		return "a text list" .. most
	end
	return field.Type
end

local function images(): string?
	for _, field in form:Get().Fields do
		if field.Key == "model_images" then
			return summary(field)
		end
	end
	return nil
end

local _images = images
