-- H7's palette, "ember": warm greys, an orange accent, a faint warm band
-- behind your messages. The TUI paints with it and never paints the
-- window's background (`bg` is only what colours fade towards).
--
-- H7 installs this file as <h7-home>/scripts/themes/init.luau. To change
-- colours, edit it there: H7 never overwrites your edits
-- (`h7 plugin reset-defaults themes --force` brings the original back).

h7.theme("ember", {
  bg = "#0c0c0c", fg = "#cccccc",
  -- text, brightest to faintest
  t0 = "#ececec", t0b = "#f2f2f2", t1 = "#cccccc", t2 = "#8c8c8c", t3 = "#5f5f5f", t4 = "#363636",
  hair = "#262626", faint = "#1f1f1f", cursor = "#d0d0d0",
  accent = "#ff8f40", accent_dim = "#a8602e", accent_deep = "#5a3018",
  -- your message: a faint warm band, an ember marker, bright bold text
  user_bg = "#2a1d13", user_mark = "#ff8f40", user_fg = "#fff4ea",
  -- the model's text
  assistant = "#d2ccc6", strong = "#f6f2ee", code = "#ffb27a", heading = "#ff9a52",
  code_kw = "#ff8f40", code_str = "#c9c48a", lnum = "#4a4440",
  -- what tools do; their lines' text, a step dimmer than the model's
  tool_text = "#a8a29c",
  look = "#e2bf8a", edit = "#ff8f40", create = "#ffc48a", run = "#a3cf8a", fail = "#ef7a68",
  web = "#8fc1b6", mcp = "#d6a7d0", agent = "#e7a87c",
  think = "#9d8f84", think_txt = "#857a72", plan = "#ff8f40",
  ok = "#a3cf8a", err = "#ef7a68", err_dim = "#b0645a",
  -- diffs
  add_fg = "#a3cf8a", del_fg = "#ef7a68", add_bg = "#15200f", del_bg = "#2a1512", diff_txt = "#d6d0ca",
  sel_bg = "#2e2016",
  meter_on = "#ff8f40", meter_off = "#2e2a27",
  -- subagents
  agent_band = "#1b1511", agent_rail = "#4a3526", head_bg = "#3a2214",
  badge_bg = "#ff8f40", badge_fg = "#1a0e06",
  -- where `/` menu entries come from
  src_h7 = "#ff8f40", src_claude = "#e2bf8a", src_user = "#ffc48a", src_project = "#a3cf8a",
  src_skill = "#d6a7d0", src_plugin = "#8fc1b6", src_script = "#e7a87c",
  -- the spinner's flicker, and the home screen's wordmark: top to bottom, and its light
  gold = "#ffd08a",
  forge_1 = "#ffd08a", forge_2 = "#ffa552", forge_3 = "#f47d30", forge_4 = "#c9561d",
  forge_light = "#fff3dc",
})
