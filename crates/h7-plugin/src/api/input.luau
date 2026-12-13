-- h7.mention and h7.input glue (Task 14): called once per state with (h7, raw, wrap) before the
-- sandbox freezes h7; it adds its functions to h7 and returns nothing.
local h7, raw, wrap = ...
h7.mention = wrap(raw.mention)
h7.input = { on_submit = wrap(raw.input_on_submit) }
