--!strict
-- A split's renderer gets the props Open or Toggle passed, like a float's.
local UI = h7:GetService("UI")

type DiffProps = { Path: string }

local diff = UI:Split({
	Id = "diff",
	Side = "right",
	Size = 0.4,
	Render = function(_scope: Scope, _win: Window, props: DiffProps): Rendered
		return UI.Text({ Text = props.Path })
	end,
})

local function show(win: Window)
	diff:Open(win, { Path = "src/main.rs" })
	diff:Toggle(win, { Path = "src/lib.rs" })
end
local _ = show
