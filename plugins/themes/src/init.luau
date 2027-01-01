--!strict
-- themes: H7's palettes as accents (spec 9.6). ember (warm greys and an
-- orange accent, for a dark terminal) and ash, its light twin. Each gives
-- one colour per tone; the person picks a palette in their client, which
-- maps the tones to its own look. Raw colours belong inside UI:Palette
-- and nowhere else (h7 plugin check, h7/raw_colour).

local UI = h7:GetService("UI")

UI:Palette("ember", {
	Label = "ember (dark)",
	Colors = {
		normal = "#cccccc",
		dim = "#5f5f5f",
		accent = "#ff6a1f",
		ok = "#a3cf8a",
		warn = "#f2c14e",
		error = "#ef7a68",
		bg = "#0c0c0c",
		border = "#363636",
	},
})

UI:Palette("ash", {
	Label = "ash (light)",
	Colors = {
		normal = "#2a2622",
		dim = "#8a827a",
		accent = "#c8561a",
		ok = "#3f7d2a",
		warn = "#9a6a00",
		error = "#b8392a",
		bg = "#f4f2ee",
		border = "#bdb5ad",
	},
})
