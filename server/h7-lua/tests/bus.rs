//! The event bus within and between runtimes.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::time::Instant;

use h7_lua::{Scripts, Setup, UiPiece, bus};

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

/// One trusted folder with a plugin named `project`.
fn load_folder(code: &str) -> (tempfile::TempDir, Scripts) {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().join(".h7").join("scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("project.luau"), code).unwrap();
    let mut scripts = Scripts::load_with(Setup {
        folder: Some(folder.path().into()),
        folder_only: true,
        ..Setup::default()
    });
    let said = notices(&mut scripts);
    assert!(said.is_empty(), "load: {said:?}");
    (folder, scripts)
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

#[test]
fn a_one_shot_timer_keeps_the_depth_of_the_handler_that_scheduled_it() {
    let (_dir, mut scripts) = load(&[(
        "a",
        r#"h7.on("a.ping", function()
  h7.after(0, function(ctx)
    local ok, err = h7.emit("ping")
    if not ok then ctx.notify(err.code) end
  end)
end)
h7.emit("ping")"#,
    )]);
    for depth in 1..=bus::MAX_DEPTH {
        let sent = scripts.take_outgoing();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].depth, depth);
        assert!(scripts.run_timers());
    }
    assert_eq!(notices(&mut scripts), ["h7/bus_too_deep"]);
    assert_eq!(scripts.next_timer(), None);
}

#[test]
fn folder_events_need_opt_in_only_in_the_global_runtime() {
    let (dir, mut folder) = load_folder(
        r#"h7.command("go", "go", function() h7.emit("ready", {n = 7}) end)
h7.on("project.ready", function(_, ctx) ctx.notify("local") end)"#,
    );
    let (_home, mut global) = load(&[(
        "watch",
        r#"h7.on("project.ready", function(_, ctx) ctx.notify("default") end)
h7.on("project.ready", function(_, ctx) ctx.notify("off") end, {from_folders = false})
local function heard(payload, ctx)
  ctx.notify(string.format("%s %s %d %d %s",
    ctx.from.plugin, ctx.from.origin, ctx.depth, payload.n, ctx.from.folder))
end
h7.on("project.ready", heard, {from_folders = true})
-- Stopping a second registration of the same function leaves the first.
h7.on("project.ready", heard):off()"#,
    )]);

    assert_eq!(run(&mut folder, "go"), ["local"]);
    let events = folder.take_outgoing();
    assert_eq!(events.len(), 1);
    assert!(folder.take_outgoing().is_empty());
    let encoded = serde_json::to_vec(&events[0]).unwrap();
    global.deliver_from_elsewhere(serde_json::from_slice(&encoded).unwrap());
    assert_eq!(
        notices(&mut global),
        [format!(
            "project folder 1 7 {}",
            h7_core::folder_key(dir.path())
        )]
    );
    assert!(global.take_outgoing().is_empty());
}

#[test]
fn replies_keep_order_and_depth_across_runtimes() {
    let (_home, mut global) = load(&[(
        "hub",
        r#"h7.command("go", "go", function()
  for i = 1, 2 do h7.emit("ping", i) end
end)
h7.on("project.pong", function(n, ctx)
  ctx.notify("pong " .. n .. " at " .. ctx.depth)
end, {from_folders = true})"#,
    )]);
    let (_dir, mut folder) = load_folder(
        r#"h7.on("hub.ping", function(n, ctx)
  ctx.notify(ctx.from.origin .. " " .. ctx.from.plugin .. " " .. n)
  h7.emit("pong", n)
end)"#,
    );

    assert!(run(&mut global, "go").is_empty());
    for event in global.take_outgoing() {
        folder.deliver_from_elsewhere(event);
    }
    assert_eq!(notices(&mut folder), ["home hub 1", "home hub 2"]);
    // Even if the folder's turn has passed, its replies wake the host.
    assert!(folder.next_timer().is_some_and(|due| due <= Instant::now()));
    let replies = folder.take_outgoing();
    assert_eq!(folder.next_timer(), None);
    assert_eq!(replies.len(), 2);
    for reply in replies {
        global.deliver_from_elsewhere(reply);
    }
    assert_eq!(notices(&mut global), ["pong 1 at 2", "pong 2 at 2"]);
    assert!(global.take_outgoing().is_empty());
}

#[test]
fn a_folder_without_sessions_keeps_unaddressed_output_during_remote_delivery() {
    let (_home, mut global) = load(&[("hub", r#"h7.emit("ping")"#)]);
    let (_dir, mut folder) = load_folder(
        r#"h7.command("show", "show", function(args, ctx) ctx.notify(args) end)
h7.on("hub.ping", function(_, ctx) ctx.notify("remote") end)"#,
    );
    assert!(folder.run_command("show", "pending", None));
    assert!(folder.run_command_from(Some(1), "show", "window", None));
    for event in global.take_outgoing() {
        folder.deliver_from_elsewhere(event);
    }
    let ui = folder.take_output_for(|| false);
    assert_eq!(ui.len(), 1);
    assert_eq!(folder.take_windows().get(&ui[0].ui_id), Some(&1));
    assert_eq!(notices(&mut folder), ["pending", "remote"]);
}

#[test]
fn the_depth_limit_counts_replies_between_a_builtin_and_a_folder() {
    let mut global = Scripts::load_with(Setup {
        builtin: Some(
            r#"h7.emit("ping")
h7.on("project.pong", function(_, ctx)
  local ok, err = h7.emit("ping")
  if not ok then ctx.notify("stopped at " .. ctx.depth .. " " .. err.code) end
end, {from_folders = true})"#,
        ),
        ..Setup::default()
    });
    let (_dir, mut folder) = load_folder(
        r#"h7.on("builtin.ping", function(_, ctx)
  assert(ctx.from.origin == "builtin")
  h7.emit("pong")
end)"#,
    );
    for _ in 0..4 {
        for ping in global.take_outgoing() {
            folder.deliver_from_elsewhere(ping);
        }
        for pong in folder.take_outgoing() {
            global.deliver_from_elsewhere(pong);
        }
    }
    assert!(notices(&mut folder).is_empty());
    assert_eq!(notices(&mut global), ["stopped at 8 h7/bus_too_deep"]);
    assert!(global.take_outgoing().is_empty());
}

#[test]
fn a_failed_load_withdraws_its_events_before_local_or_remote_delivery() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("broken.luau"),
        r#"h7.emit("ready")
error("failed after emit")"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("watch.luau"),
        r#"h7.on("broken.ready", function(_, ctx) ctx.notify("heard") end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    let said = notices(&mut scripts);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("failed after emit"), "{said:?}");
    assert!(scripts.take_outgoing().is_empty());
}
