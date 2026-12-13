-- chrome (test fixture): fills the top bar and the status line, which H7 leaves
-- empty, and offers an inline picker. The live values (`value = ...`) are kept
-- current by the window itself: no plugin code runs when the model changes.

local function header(colour)
    h7.ui.header({
        { text = " h7.dev ", fg = colour, tone = "accent", bold = true },
        { value = "session_name", text = " {} ", tone = "dim" },
        { value = "model", text = " {} ", align = "right" },
    }, { priority = 10 })
end

header(nil)

h7.ui.statusline({
    { value = "mode", text = " {} ", tone = "dim" },
    { value = "git_branch", text = " on {} ", tone = "accent" },
    { value = "hints", text = "{} ", align = "right", tone = "dim", priority = -1 },
})

h7.command("colour", function(_, ctx)
    h7.ui.pick({
        client = ctx.client, -- this window only; without it, every window
        title = "Header colour",
        items = {
            { label = "Red", hint = "warm", value = "#ff5f5f" },
            { label = "Blue", hint = "cool", value = "#5f87ff" },
        },
        on_pick = function(colour, ctx)
            header(colour)
            ctx.notify("header is " .. colour)
        end,
    })
end)
