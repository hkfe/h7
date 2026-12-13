-- h7.os glue (Task 22): called once per state with (h7, raw, wrap) before the sandbox freezes h7;
-- it adds its functions to h7 and returns nothing.
local h7, raw, wrap = ...
h7.os = {
    notify = wrap(raw.os_notify),
    clipboard = {
        get = wrap(raw.os_clipboard_get),
        set = wrap(raw.os_clipboard_set),
    },
}
