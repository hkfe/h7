//! The event bus within one runtime: `h7.emit` and `h7.on("<plugin>.<name>")`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{Scripts, UiPiece};

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Plugins `(name, code)` loaded together.
fn load(plugins: &[(&str, &str)]) -> (tempfile::TempDir, Scripts) {
    let dir = tempfile::tempdir().unwrap();
    for (name, code) in plugins {
        fs::write(dir.path().join(format!("{name}.luau")), code).unwrap();
    }
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = notices(&mut scripts);
    assert!(said.is_empty(), "load: {said:?}");
    (dir, scripts)
}

fn run(scripts: &mut Scripts, command: &str) -> Vec<String> {
    assert!(scripts.run_command(command, "", None), "{command}");
    notices(scripts)
}

#[test]
fn another_plugin_hears_an_event_after_the_emitter_returns_in_order() {
    let (_dir, mut scripts) = load(&[
        (
            "a",
            r#"h7.command("go", "go", function(args, ctx)
  for n = 1, 3 do
    local ok, err = h7.emit("pushed", {n = n, list = h7.array()})
    ctx.notify("sent " .. n .. " " .. tostring(ok) .. " " .. tostring(err))
  end
end)"#,
        ),
        (
            "b",
            r#"h7.on("a.pushed", function(payload, ctx)
  ctx.notify(string.format("b heard %d from %s (%s) at %d, list %d",
    payload.n, ctx.from.plugin, ctx.from.origin, ctx.depth, #payload.list))
end)
h7.on("b.pushed", function() error("never") end)
h7.on("*", function(e, ctx) ctx.notify("star heard " .. tostring(e.kind)) end)"#,
        ),
    ]);
    assert_eq!(
        run(&mut scripts, "go"),
        [
            "sent 1 true nil",
            "sent 2 true nil",
            "sent 3 true nil",
            "b heard 1 from a (home) at 1, list 0",
            "b heard 2 from a (home) at 1, list 0",
            "b heard 3 from a (home) at 1, list 0",
        ]
    );
}

#[test]
fn a_payload_is_read_only_and_names_are_checked() {
    let (_dir, mut scripts) = load(&[
        (
            "a",
            r#"h7.command("go", "go", function(args, ctx)
  ctx.notify(tostring((pcall(h7.emit, "Bad/Name"))))
  ctx.notify(tostring((pcall(h7.emit, "fn", {f = print}))))
  h7.emit("x", {v = 1})
end)"#,
        ),
        (
            "b",
            r#"h7.on("a.x", function(payload, ctx)
  ctx.notify(tostring((pcall(function() payload.v = 2 end))) .. " " .. payload.v)
end)"#,
        ),
    ]);
    assert_eq!(run(&mut scripts, "go"), ["false", "false", "false 1"]);
}

#[test]
fn too_large_and_too_deep_are_errors() {
    let (_dir, mut scripts) = load(&[(
        "a",
        r#"h7.command("big", "big", function(args, ctx)
  local ok, err = h7.emit("big", {text = string.rep("x", 70000)})
  ctx.notify(tostring(ok) .. " " .. err.code)
end)
h7.on("a.ping", function(payload, ctx)
  local ok, err = h7.emit("ping", {})
  if not ok then ctx.notify("stopped at " .. ctx.depth .. " " .. err.code) end
end)
h7.command("deep", "deep", function(args, ctx) h7.emit("ping") end)
"#,
    )]);
    assert_eq!(run(&mut scripts, "big"), ["false h7/bus_too_large"]);
    assert_eq!(run(&mut scripts, "deep"), ["stopped at 8 h7/bus_too_deep"]);
}

#[test]
fn a_plugin_emits_at_most_200_events_a_second() {
    let (_dir, mut scripts) = load(&[(
        "a",
        r#"h7.command("fast", "fast", function(args, ctx)
  local refused = 0
  for i = 1, 250 do
    local ok, err = h7.emit("tick")
    if not ok and err.code == "h7/bus_rate" then refused += 1 end
  end
  ctx.notify("refused " .. refused)
end)"#,
    )]);
    assert_eq!(run(&mut scripts, "fast"), ["refused 50"]);
}

#[test]
fn bus_kinds_are_not_asked_of_the_server() {
    let (_dir, scripts) = load(&[("b", r#"h7.on("a.pushed", function() end)"#)]);
    let (_, kinds) = scripts.wants();
    assert!(!kinds.contains("a.pushed"), "{kinds:?}");
}

#[test]
fn another_plugin_cannot_emit_with_a_borrowed_emit() {
    let (_dir, mut scripts) = load(&[
        ("a", r#"return {emit = h7.emit}"#),
        (
            "b",
            r#"h7.command("go", "go", function(args, ctx)
  local ok, err = pcall(h7.require("a").emit, "changed")
  ctx.notify(tostring(ok) .. " " .. tostring(err):match("sends as the plugin it belongs to") )
end)
h7.on("a.changed", function(_, ctx) ctx.notify("heard") end)"#,
        ),
    ]);
    assert_eq!(
        run(&mut scripts, "go"),
        ["false sends as the plugin it belongs to"]
    );
}

#[test]
fn awaiting_in_a_handler_keeps_its_depth() {
    let (_dir, mut scripts) = load(&[(
        "a",
        r#"h7.on("a.ping", function(payload, ctx)
  h7.spawn(function() end):await()
  local ok, err = h7.emit("ping", {})
  if not ok then ctx.notify("stopped at " .. ctx.depth .. " " .. err.code) end
end)
h7.command("deep", "deep", function(args, ctx) h7.emit("ping") end)"#,
    )]);
    assert_eq!(run(&mut scripts, "deep"), ["stopped at 8 h7/bus_too_deep"]);
}
