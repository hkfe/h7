//! Versioned interfaces between plugins in one runtime.

use std::{fs, io};

use h7_lua::{Scripts, UiPiece};

fn load_files(files: &[(&str, &str)]) -> io::Result<(tempfile::TempDir, Scripts)> {
    let dir = tempfile::tempdir()?;
    for (name, code) in files {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, code)?;
    }
    let scripts = Scripts::load(vec![dir.path().into()]);
    Ok((dir, scripts))
}

/// A consumer that looks up exports when /probe runs.
fn load(files: &[(&str, &str)], probe: &str) -> io::Result<(tempfile::TempDir, Scripts)> {
    let consumer = format!("h7.command('probe', 'probe', function(_, ctx)\n{probe}\nend)");
    let mut files = files.to_vec();
    files.push(("consumer.luau", &consumer));
    let (dir, mut scripts) = load_files(&files)?;
    let said = notices(&mut scripts);
    assert!(said.is_empty(), "load: {said:?}");
    Ok((dir, scripts))
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn run(scripts: &mut Scripts) -> Vec<String> {
    assert!(scripts.run_command("probe", "", None));
    notices(scripts)
}

#[test]
fn the_highest_matching_version_wins_then_the_first_name() -> io::Result<()> {
    for order in [
        "h7.require('first')\nh7.require('last')",
        "h7.require('last')\nh7.require('first')",
    ] {
        let (_dir, mut scripts) = load(
            &[
                ("bootstrap.luau", order),
                (
                    "first.luau",
                    r#"h7.provide("git.status", "1.9.0", {name = "old"})
h7.provide("git.status", "2.0.0", {name = "first"})"#,
                ),
                (
                    "last.luau",
                    r#"h7.provide("git.status", "1.10.0", {name = "new"})
h7.provide("git.status", "2.0.0", {name = "last"})
h7.provide("git.status", "3.0.0-beta.1", {name = "beta"})"#,
                ),
            ],
            r#"assert(h7.api.has("exports"))
local function show(range)
  local api, err = h7.use("git.status", range)
  assert(err == nil)
  ctx.notify(api.name)
end
show("~1.9")
show("^1")
show(">=2")
show(nil)"#,
        )?;
        assert_eq!(
            run(&mut scripts),
            ["old", "new", "first", "beta"],
            "{order}"
        );
    }
    Ok(())
}

#[test]
fn missing_interface_and_wrong_version_are_distinct_errors() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[("git.luau", r#"h7.provide("git.status", "1.0.0", {})"#)],
        r#"for _, name in {"git.log", "git.status"} do
  local api, err = h7.use(name, "^2")
  assert(api == nil and #err.message > 0)
  assert(table.isfrozen(err) and not pcall(function() err.code = "changed" end))
  ctx.notify(err.code)
end"#,
    )?;
    assert_eq!(
        run(&mut scripts),
        ["h7/export_missing", "h7/export_version"]
    );
    Ok(())
}

#[test]
fn data_is_copied_and_frozen_in_both_directions() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[(
            "provider.luau",
            r#"local state = {items = {1, h7.null}}
h7.provide("git.status", "1.0.0", {
  initial = state,
  read = function(arg, callback)
    assert(table.isfrozen(arg) and table.isfrozen(arg.items))
    local reply = callback(state)
    assert(table.isfrozen(reply.items))
    return state, function()
      state.items[1] = 3
      return arg.items[1], reply.items[1]
    end
  end,
})
state.items[1] = 2"#,
        )],
        r#"local api = h7.use("git.status")
assert(table.isfrozen(api) and table.isfrozen(api.initial.items))
assert(api.initial.items[1] == 1 and api.initial.items[2] == h7.null)
local arg, reply = {items = {4}}, {items = {5}}
local result, change = api.read(arg, function(value)
  assert(table.isfrozen(value.items))
  return reply
end)
arg.items[1], reply.items[1] = 6, 7
local a, b = change()
assert(table.isfrozen(result) and table.isfrozen(result.items))
ctx.notify(string.format("%d %d %d", result.items[1], a, b))"#,
    )?;
    assert_eq!(run(&mut scripts), ["2 4 5"]);
    Ok(())
}

#[test]
fn an_export_cannot_wait_on_a_pending_future() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[(
            "git.luau",
            r#"h7.provide("git.status", "1.0.0", {
  wait = function() return h7.spawn(function() return true end):await() end,
})
local ok, err = pcall(h7.use("git.status").wait)
assert(not ok and tostring(err):find("exported function"))"#,
        )],
        r#"local ok, err = pcall(h7.use("git.status").wait)
assert(not ok)
local message = tostring(err)
assert(message:find("h7/not_async:") and message:find("exported function"), message)
local value = h7.spawn(function() return "caller resumed" end):await()
ctx.notify(value)"#,
    )?;
    assert_eq!(run(&mut scripts), ["caller resumed"]);
    Ok(())
}

#[test]
fn an_export_rethrows_the_original_message_or_error_table() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[(
            "git.luau",
            r#"h7.provide("git.status", "1.0.0", {
  plain = function() error("no repository", 0) end,
  typed = function() error(h7.error("busy", {message = "try later", retry = true})) end,
})"#,
        )],
        r#"local api = h7.use("git.status")
local ok, message = pcall(api.plain)
assert(not ok and message == "no repository")
local success, err = pcall(api.typed)
assert(not success and err.code == "git/busy" and err.retry)
assert(table.isfrozen(err) and table.isfrozen(err.details))
ctx.notify(tostring(err))"#,
    )?;
    assert_eq!(run(&mut scripts), ["git/busy: try later"]);
    Ok(())
}

#[test]
fn returned_errors_keep_their_metatable_and_frozen_details() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[(
            "git.luau",
            r#"local err = h7.error("missing", {message = "no {branch}", branch = "main"})
h7.provide("git.status", "1.0.0", {
  read = function() return nil, err, {nested = err} end,
  plain = setmetatable({code = "git/missing", message = "plain"}, {
    __tostring = function() return "custom" end,
  }),
})"#,
        )],
        r#"local api = h7.use("git.status")
local value, err, data = api.read()
assert(value == nil and err.details.branch == "main")
assert(table.isfrozen(err) and table.isfrozen(err.details))
assert(getmetatable(err) == false and getmetatable(api.plain) == nil)
ctx.notify(tostring(err))
ctx.notify(tostring(data.nested))"#,
    )?;
    assert_eq!(
        run(&mut scripts),
        ["git/missing: no main", "git/missing: no main"]
    );
    Ok(())
}

#[test]
fn an_export_reads_the_callers_store_and_preserves_nil() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[(
            "provider.luau",
            r#"assert(h7.store.set("branch", "provider"))
h7.provide("git.status", "1.0.0", {
  read = function(first, key)
    assert(first == nil)
    return nil, h7.store.get(key)
  end,
})"#,
        )],
        r#"assert(h7.store.set("branch", "caller"))
local api = h7.use("git.status")
local first, value = api.read(nil, "branch")
assert(first == nil)
ctx.notify(value)"#,
    )?;
    assert_eq!(run(&mut scripts), ["caller"]);
    Ok(())
}

#[test]
fn bad_names_versions_and_non_json_data_throw() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[(
            "provider.luau",
            r#"assert(not pcall(h7.provide, "plain", "1.0.0", {}))
assert(not pcall(h7.provide, "git.status", "^1", {}))
assert(not pcall(h7.provide, "git.status", "1.0.0", {true}))
assert(not pcall(h7.provide, "git.status", "1.0.0", {data = {1, x = 2}}))
h7.provide("git.status", "1.0.0", {
  bad = function() return math.huge end,
  ignore = function() end,
})"#,
        )],
        r#"assert(not pcall(h7.use, "Git.status"))
assert(not pcall(h7.use, "git.status", "bad"))
assert(not pcall(h7.use, "git.status", 1))
local api = h7.use("git.status")
local cycle = {}
cycle.self = cycle
assert(not pcall(api.ignore, cycle))
assert(not pcall(api.bad))
ctx.notify("checked")"#,
    )?;
    assert_eq!(run(&mut scripts), ["checked"]);
    Ok(())
}

#[test]
fn a_schema_two_provider_must_declare_the_interface_and_version() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[
            (
                "git/plugin.toml",
                r#"schema = 2
name = "git"
version = "1.0.0"
description = "x"
[h7]
api = "^1"
[exports]
provides = { "git.status" = "1.3.0" }"#,
            ),
            (
                "git/init.luau",
                r#"local function refused(name, version)
  local ok, err = pcall(h7.provide, name, version, {})
  assert(not ok and tostring(err):match("h7/bad_argument:"))
end
refused("git.log", "1.3.0")
refused("git.status", "1.3.1")
h7.provide("git.status", "1.3.0", {branch = "main"})"#,
            ),
        ],
        r#"ctx.notify(h7.use("git.status").branch)"#,
    )?;
    assert_eq!(run(&mut scripts), ["main"]);
    Ok(())
}

#[test]
fn a_consumer_cannot_cache_an_export_from_a_plugin_still_loading() -> io::Result<()> {
    let (_dir, mut scripts) = load_files(&[
        (
            "base/init.luau",
            r#"h7.provide("git.status", "1.0.0", {read = function() return "v1" end})
h7.require("broken/publish")
assert(h7.use("git.status").read() == "v1")"#,
        ),
        (
            "broken/init.luau",
            r#"assert(h7.use("git.status").read() == "v2")
h7.provide("git.status", "2.0.0", {read = function() return "pending" end})
h7.require("consumer")
error("failed after require")"#,
        ),
        (
            "broken/publish.luau",
            r#"h7.provide("git.status", "2.0.0", {read = function() return "v2" end})"#,
        ),
        (
            "consumer.luau",
            r#"local cached = h7.use("git.status")
h7.command("probe", "probe", function(_, ctx) ctx.notify(cached.read()) end)"#,
        ),
    ])?;
    let said = notices(&mut scripts);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("failed after require"), "{said:?}");
    assert_eq!(run(&mut scripts), ["v1"]);
    Ok(())
}

#[test]
fn a_failed_submodule_preserves_the_original_and_its_cached_functions() -> io::Result<()> {
    let (_dir, mut scripts) = load(
        &[
            (
                "git/init.luau",
                r#"h7.provide("git.status", "1.0.0", {read = function() return "original" end})"#,
            ),
            (
                "git/broken.luau",
                r#"h7.provide("git.status", "1.0.0", {read = function() return "replacement" end})
assert(h7.use("git.status").read() == "replacement")
error("replacement failed")"#,
            ),
            (
                "git/fixed.luau",
                r#"h7.provide("git.status", "1.0.0", {read = function() return "fixed" end})"#,
            ),
        ],
        r#"local cached = h7.use("git.status").read
assert(not pcall(h7.require, "git/broken"))
ctx.notify(cached())
ctx.notify(h7.use("git.status").read())
h7.require("git/fixed")
assert(not pcall(cached))
ctx.notify(h7.use("git.status").read())"#,
    )?;
    let said = run(&mut scripts);
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(said[0].contains("replacement failed"), "{said:?}");
    assert_eq!(&said[1..], ["original", "original", "fixed"]);
    Ok(())
}

#[test]
fn a_failed_load_withdraws_its_exports() -> io::Result<()> {
    let (dir, mut scripts) = load(
        &[],
        r#"local _, err = h7.use("git.status")
ctx.notify(err.code)"#,
    )?;
    fs::write(
        dir.path().join("broken.luau"),
        r#"h7.provide("git.status", "1.0.0", {})
h7.after(0, function(ctx)
  assert(not h7.use("git.status"))
  h7.provide("git.status", "1.0.0", {})
  assert(not h7.use("git.status"))
  ctx.notify("timer ran")
end)
error("failed after provide")"#,
    )?;
    assert!(scripts.reload_if_changed());
    let said = notices(&mut scripts);
    assert!(
        said.iter().any(|n| n.contains("failed after provide")),
        "{said:?}"
    );
    assert_eq!(run(&mut scripts), ["h7/export_missing"]);
    // Its timer went with it, so it cannot publish later either.
    let _ = scripts.run_timers();
    assert!(notices(&mut scripts).is_empty());
    assert_eq!(run(&mut scripts), ["h7/export_missing"]);
    Ok(())
}

#[test]
fn turning_off_one_provider_leaves_the_other_until_reload() -> io::Result<()> {
    let (dir, mut scripts) = load(
        &[
            (
                "good.luau",
                r#"h7.provide("git.status", "1.0.0", {name = function() return "good" end})"#,
            ),
            (
                "bad.luau",
                r#"h7.provide("git.status", "2.0.0", {name = function() return "bad" end})
h7.on("tick", function() error("boom") end)
return function() h7.provide("git.status", "2.0.0", {}) end"#,
            ),
        ],
        r#"if cached then
  assert(not pcall(cached))
  republish() -- a late call on the turned-off provider is ignored
end
local api, err = h7.use("git.status")
if api and not cached then republish = h7.require("bad") end
cached = api and api.name
ctx.notify(if api then api.name() else err.code)"#,
    )?;
    assert_eq!(run(&mut scripts), ["bad"]);
    for _ in 0..5 {
        scripts.dispatch(&serde_json::json!({"kind": "tick"}), None);
    }
    assert_eq!(scripts.turned_off().len(), 1);
    scripts.take_output();
    assert_eq!(run(&mut scripts), ["good"]);
    fs::remove_file(dir.path().join("good.luau"))?;
    assert!(scripts.reload_if_changed());
    assert_eq!(run(&mut scripts), ["h7/export_missing"]);
    Ok(())
}
