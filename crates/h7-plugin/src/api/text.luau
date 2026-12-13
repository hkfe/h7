-- h7.text glue (GAP-12): called once per state with (h7, raw, wrap) before the sandbox freezes h7;
-- it adds its functions to h7 and returns nothing.
local h7, raw, wrap = ...
local html_to_text = wrap(raw.text_html_to_text)
h7.text = {
    html_to_text = function(html, opts)
        local text, title = html_to_text(html, opts)
        return { text = text, title = title }
    end,
}
