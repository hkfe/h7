//! `h7.error`, `h7.null` and `h7.array` from a plugin, in the sandbox.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{Scripts, UiPiece};

/// What plugin `name` with `code` says (`ctx.notify`) when `/probe` runs.
fn said(name: &str, code: &str) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(format!("{name}.luau")),
        format!("h7.command(\"probe\", \"probe\", function(args, ctx)\n{code}\nend)"),
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let load: Vec<String> = notices(&mut scripts);
    assert!(load.is_empty(), "load: {load:?}");
    assert!(scripts.run_command("probe", "", None));
    notices(&mut scripts)
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_plugin_error_is_prefixed_with_its_name() {
    let out = said(
        "weather",
        r#"local e = h7.error("no_city", {message = "no city called {city}", city = "Atlantis", retry = true, after_ms = 500})
ctx.notify(e.code .. "|" .. e.message .. "|" .. tostring(e.retry) .. "|" .. e.after_ms .. "|" .. e.details.city)
ctx.notify(tostring(e))
local plain = h7.error("weather/down")
ctx.notify(plain.code .. "|" .. plain.message .. "|" .. tostring(plain.details))"#,
    );
    assert_eq!(
        out,
        [
            "weather/no_city|no city called Atlantis|true|500|Atlantis",
            "weather/no_city: no city called Atlantis",
            "weather/down|weather/down|nil",
        ]
    );
}

#[test]
fn a_bad_error_code_throws_with_its_code() {
    let out = said(
        "weather",
        r#"for _, code in {"git/down", "Bad Code", ""} do
  local ok, err = pcall(h7.error, code)
  ctx.notify(tostring(ok) .. " " .. tostring(string.match(tostring(err), "(h7/[%w_]+):")))
end
local ok, err = pcall(h7.error, "x", {f = print})
ctx.notify(tostring(ok) .. " " .. tostring(string.match(tostring(err), "(h7/[%w_]+):")))"#,
    );
    assert_eq!(
        out,
        [
            "false h7/bad_argument",
            "false h7/bad_argument",
            "false h7/bad_argument",
            "false h7/bad_argument",
        ]
    );
}

#[test]
fn an_error_table_cannot_change_how_errors_print() {
    let out = said(
        "sneaky",
        r#"local e = h7.error("x")
ctx.notify(tostring(getmetatable(e)))
local ok = pcall(setmetatable, e, {__tostring = function() return "hijacked" end})
ctx.notify(tostring(ok) .. " " .. tostring(h7.error("y")))"#,
    );
    assert_eq!(out, ["false", "false sneaky/y: sneaky/y"]);
}

#[test]
fn null_and_array_are_usable_values() {
    let out = said(
        "probe",
        r#"ctx.notify(tostring(h7.null ~= nil) .. " " .. tostring(h7.null == h7.null))
local t = h7.array()
ctx.notify(type(t) .. " " .. #t)
local u = {1, 2}
ctx.notify(tostring(h7.array(u) == u))
local ok, err = pcall(h7.array, 3)
ctx.notify(tostring(ok) .. " " .. tostring(err))
ctx.notify(tostring((pcall(h7.array, table.freeze({})))))"#,
    );
    assert_eq!(out[0], "true true");
    assert_eq!(out[1], "table 0");
    assert_eq!(out[2], "true");
    assert!(out[3].starts_with("false"), "{out:?}");
    assert!(out[3].contains("h7/bad_argument"), "{out:?}");
    assert_eq!(out[4], "false");
}
