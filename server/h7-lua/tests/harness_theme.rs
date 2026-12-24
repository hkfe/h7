//! The test harness's Theme mock refuses the palettes H7's Theme host
//! refuses, with its codes: a key that is not a token, a missing token, a
//! value that is not a colour, and anything but a table.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::harness::{self, Options};

const INIT: &str = r##"
local Theme = h7:GetService("Theme")
local Log = h7:GetService("Log")
local TOKENS = {
	"bg", "fg", "t0", "t0b", "t1", "t2", "t3", "t4", "hair", "faint", "cursor",
	"accent", "accent_dim", "accent_deep", "ok", "warn", "err", "err_dim",
	"user_bg", "user_mark", "user_fg", "assistant", "strong", "code", "heading",
	"code_kw", "code_str", "lnum", "tool_text",
	"look", "edit", "create", "run", "fail", "web", "mcp", "agent", "think", "think_txt", "plan",
	"add_fg", "del_fg", "add_bg", "del_bg", "diff_txt", "sel_bg", "meter_on", "meter_off",
	"agent_band", "agent_rail", "head_bg", "badge_bg", "badge_fg",
	"src_h7", "src_claude", "src_user", "src_project", "src_skill", "src_plugin", "src_script",
	"gold", "forge_1", "forge_2", "forge_3", "forge_4", "forge_light",
}
local function palette(extra)
	local p = {}
	for _, token in TOKENS do
		p[token] = "#cccccc"
	end
	p.bg = "#0c0c0c"
	for k, v in extra or {} do
		p[k] = v
	end
	return p
end
local function try(name, value)
	local ok, err = pcall(function()
		Theme:Register(name, value)
	end)
	Log:Info(name .. " " .. (if ok then "ok" else string.match(tostring(err), "h7/[%w_]+") or tostring(err)))
end
try("extra", palette({ accnet = "#ff8f40" }))
local missing = palette()
missing.gold = nil
try("missing", missing)
try("notcolour", palette({ fg = "white" }))
try("nottable", "ember")
try("good", palette())
"##;

#[test]
fn the_mock_refuses_the_palettes_h7_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        "schema = 3\nname = \"probe\"\nversion = \"0.1.0\"\n\n[services]\n\
         theme = { version = \"^2.0\", scopes = [\"define\"], why = \"sets colours\" }\nlog = \"^2.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/init.luau"), INIT).unwrap();
    fs::write(
        root.join("tests/probe.spec.luau"),
        r#"
it("refuses what H7 refuses", function()
    local h = H7Test.new()
    h:Start()
    expect(h.Logs):toEqual({
        "info: extra h7/theme_incomplete",
        "info: missing h7/theme_incomplete",
        "info: notcolour h7/theme_incomplete",
        "info: nottable h7/bad_argument",
        "info: good ok",
    })
end)
"#,
    )
    .unwrap();
    let tests = harness::run(root, &Options::default()).unwrap();
    assert!(!tests.is_empty());
    let failed: Vec<_> = (tests.iter())
        .filter(|t| !t.ok)
        .map(|t| format!("{}: {}", t.name, t.message.as_deref().unwrap_or("")))
        .collect();
    assert!(failed.is_empty(), "failed:\n{}", failed.join("\n"));
}
