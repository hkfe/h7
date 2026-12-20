//! `h7.store` from plugins sharing a book, without the server's writer.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use h7_lua::{Scripts, Setup, StoreBook, StoreWrite, UiPiece};

/// Load the scripts in a temporary home with a fresh book.
fn load(home: &Path) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![home.into()],
        store: Some(StoreBook::new(home)),
        ..Setup::default()
    })
}

/// What a plugin said, including errors from loading or running it.
fn notices(scripts: &mut Scripts) -> Vec<String> {
    scripts
        .take_output()
        .into_iter()
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// Run a command and collect its notices.
fn run(scripts: &mut Scripts, command: &str, args: &str) -> Vec<String> {
    let handled = scripts.run_command(command, args, None);
    let notices = notices(scripts);
    assert!(handled, "{command}: {notices:?}");
    notices
}

/// Run the assertions in `code` with a fresh plugin's store.
fn probe(code: &str) {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("p.luau"),
        format!(
            r#"h7.command("probe", "probe", function(args, ctx)
  local s = h7.store
  {code}
  ctx.notify("ok")
end)"#
        ),
    )
    .unwrap();
    let mut scripts = load(home.path());
    assert_eq!(run(&mut scripts, "probe", ""), ["ok"]);
}

#[test]
fn every_json_shape_round_trips_and_tables_are_fresh() {
    probe(
        r#"assert(h7.api.has("store"))
  assert(s.get("missing") == nil)
  assert(s.set("null", nil))
  assert(s.get("null") == h7.null)
  local t = {list = {false, h7.null, -2.5, 3, "hé", true}, a = h7.array(), o = {}, x = h7.null}
  local ok, err = s.set("t", t)
  assert(ok == true and err == nil)
  t.list[1] = true
  local v = s.get("t")
  assert(v.x == h7.null and #v.list == 6)
  assert(v.list[1] == false and v.list[2] == h7.null and v.list[3] == -2.5)
  assert(v.list[4] == 3 and v.list[5] == "hé" and v.list[6] == true)
  v.list[2] = 9
  assert(s.get("t").list[2] == h7.null)
  assert(next(v.a) == nil and next(v.o) == nil)
  -- Only the empty array retains an array mark when read back.
  v.a.k, v.o.k = 1, 1
  assert(not s.set("array", v.a))
  assert(s.set("object", v.o))"#,
    );
}

#[test]
fn quota_counts_encoded_data_and_a_failed_replacement_keeps_the_old_value() {
    probe(
        r#"local quota = s.usage().quota
  assert(quota == 1024 * 1024 and s.usage().bytes == 2)
  assert(s.set("k", "hé\n"))
  assert(s.usage().bytes == #'{"k":"hé\\n"}')
  local full = string.rep("x", quota - #'{"k":""}')
  assert(s.set("k", full))
  assert(s.usage().bytes == quota)
  local ok, err = s.set("k", full .. "!")
  assert(ok == false and err.code == "h7/store_quota")
  assert(s.get("k") == full and s.usage().bytes == quota)
  s.delete("k")
  assert(s.usage().bytes == 2)"#,
    );
}

#[test]
fn a_reloaded_store_over_quota_counts_compact_data_and_refuses_only_growth() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("plugin-data/p");
    fs::create_dir_all(&dir).unwrap();
    let file = serde_json::json!({
        "version": 0,
        "data": {"pad": "x".repeat(1024 * 1024), "k": "ab"}
    });
    fs::write(
        dir.join("store.json"),
        serde_json::to_vec_pretty(&file).unwrap(),
    )
    .unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"h7.command("check", "", function(_, ctx)
  local s = h7.store
  local usage = s.usage()
  assert(usage.bytes == usage.quota + #'{"k":"ab","pad":""}')
  assert(table.concat(s.keys(), ",") == "k,pad")
  local ok, err = s.set("k", "abc")
  assert(ok == false and err.code == "h7/store_quota")
  assert(s.get("k") == "ab" and s.usage().bytes == usage.bytes)
  assert(s.set("k", "cd") and s.get("k") == "cd")
  assert(s.set("k", "e") and s.usage().bytes == usage.bytes - 1)
  s.delete("pad")
  assert(s.usage().bytes == #'{"k":"e"}')
  assert(s.set("k", "abc"))
  ctx.notify("ok")
end)"#,
    )
    .unwrap();
    assert_eq!(run(&mut load(home.path()), "check", ""), ["ok"]);
}

#[test]
fn an_unserializable_value_reports_its_path_and_changes_nothing() {
    probe(
        r#"assert(s.set("old", 1))
  local ok, err = s.set("old", {a = {b = {1, 2, print}}})
  assert(ok == false and err.code == "h7/store_unserializable")
  assert(err.details.path == "a.b[3]" and s.get("old") == 1)"#,
    );
}

#[test]
fn nested_values_leave_room_for_the_file_and_data_objects() {
    probe(
        r#"local t = true
  for i = 1, 125 do t = {t} end
  assert(s.set("deep", t))
  local ok, err = s.set("deep", {t})
  assert(ok == false and err.code == "h7/store_unserializable")
  assert(err.details.path == string.rep("[1]", 125))
  local v = s.get("deep")
  for i = 1, 125 do v = v[1] end
  assert(v == true)"#,
    );
}

#[test]
fn keys_are_sorted_and_filtered_by_prefix() {
    probe(
        r#"for _, k in {"cat", "car", "dog", "acat"} do assert(s.set(k, 1)) end
  assert(table.concat(s.keys(), ",") == "acat,car,cat,dog")
  assert(s.usage().bytes == #'{"acat":1,"car":1,"cat":1,"dog":1}')
  assert(table.concat(s.keys("ca"), ",") == "car,cat")
  s.delete("car")
  s.delete("car")
  assert(s.usage().bytes == #'{"acat":1,"cat":1,"dog":1}')
  assert(s.get("car") == nil and #s.keys("car") == 0)
  assert(table.concat(s.keys("ca"), ",") == "cat")"#,
    );
}

#[test]
fn a_key_must_be_a_nonempty_string() {
    probe(
        r#"for _, f in {s.get, s.set, s.delete} do
    for _, key in {"", 42, false} do
      local ok, err = pcall(f, key, true)
      assert(not ok and string.find(tostring(err), "h7/bad_argument", 1, true))
    end
  end"#,
    );
}

#[test]
fn the_book_reads_a_store_once_on_first_use() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"h7.command("read", "read", function(args, ctx) ctx.notify(h7.store.get("k")) end)"#,
    )
    .unwrap();
    let mut scripts = load(home.path());
    let dir = home.path().join("plugin-data").join("p");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("store.json");
    fs::write(&file, r#"{"version":0,"data":{"k":"first"}}"#).unwrap();
    assert_eq!(run(&mut scripts, "read", ""), ["first"]);
    fs::write(&file, r#"{"version":0,"data":{"k":"second"}}"#).unwrap();
    assert_eq!(run(&mut scripts, "read", ""), ["first"]);
}

#[test]
fn a_purge_marked_while_h7_ran_deletes_the_data_before_it_is_read() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("plugin-data/p");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("store.json"),
        r#"{"version":0,"data":{"k":"old"}}"#,
    )
    .unwrap();
    // `h7 plugin remove p --purge` while a server ran: only marked.
    fs::write(dir.join(".purge"), "").unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"h7.command("use", "", function(_, ctx)
  assert(h7.store.get("k") == nil)
  assert(h7.store.set("k", "new"))
  assert(h7.store.get("k") == "new")
  ctx.notify("ok")
end)"#,
    )
    .unwrap();
    let mut scripts = load(home.path());
    assert_eq!(run(&mut scripts, "use", ""), ["ok"]);
    // Deleted, mark and all: the writer has nothing left to purge.
    assert!(!dir.exists());
}

fn marker_plugin(home: &Path, book: &StoreBook) -> impl Fn() -> Scripts {
    fs::write(
        home.join("p.luau"),
        r#"h7.command("flush", "", function(_, ctx)
  assert(h7.store.flush():await())
  ctx.notify("flushed")
end)
h7.command("use", "", function(_, ctx)
  assert(h7.store.get("k") == nil)
  assert(h7.store.flush():await())
  assert(h7.store.set("k", "new"))
  ctx.notify(h7.store.get("k"))
end)
h7.command("late", "", function(_, ctx)
  local ok, err = h7.store.set("k", "stale")
  ctx.notify(ok and "overwritten" or err.code)
end)"#,
    )
    .unwrap();
    move || {
        Scripts::load_with(Setup {
            dirs: vec![home.into()],
            store: Some(book.clone()),
            ..Setup::default()
        })
    }
}

#[test]
fn a_marker_read_error_during_discovery_can_recover_without_a_reload() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("plugin-data/p");
    let marker = dir.join(".purge");
    let book = StoreBook::new(home.path());
    let runtime = marker_plugin(home.path(), &book);
    // The book already knows this purge id before discovery fails.
    fs::create_dir_all(&dir).unwrap();
    fs::write(&marker, "first").unwrap();
    assert_eq!(run(&mut runtime(), "flush", ""), ["flushed"]);
    fs::create_dir_all(&marker).unwrap(); // Cannot be read as a file.
    let mut scripts = runtime();
    let mut delayed = runtime();
    fs::remove_dir(&marker).unwrap();
    fs::write(&marker, "first").unwrap();
    assert_eq!(run(&mut scripts, "use", ""), ["new"]);
    // Neither the recovered binding nor another runtime still waiting
    // for its first use may adopt a purge after the script was removed.
    fs::remove_file(home.path().join("p.luau")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(&marker, "second").unwrap();
    assert_eq!(run(&mut delayed, "late", ""), ["h7/store_io"]);
    assert_eq!(run(&mut scripts, "late", ""), ["h7/store_io"]);
}

#[test]
fn an_old_callback_cannot_adopt_a_new_purge_after_a_marker_read_error() {
    let home = tempfile::tempdir().unwrap();
    let marker = home.path().join("plugin-data/p/.purge");
    fs::create_dir_all(&marker).unwrap();
    let book = StoreBook::new(home.path());
    let runtime = marker_plugin(home.path(), &book);
    let mut old = runtime();
    assert_eq!(run(&mut old, "late", ""), ["h7/store_io"]);
    // Leave the entry untouched to simulate a reinstall preserving its mtime.
    fs::remove_dir(&marker).unwrap();
    fs::write(&marker, "replacement").unwrap();
    let mut replacement = runtime();
    assert_eq!(run(&mut replacement, "use", ""), ["new"]);
    assert!(run(&mut replacement, "flush", "").is_empty());
    assert!(
        book.write_next(Duration::ZERO, Duration::ZERO, |dir, bytes| {
            fs::create_dir_all(dir)?;
            fs::write(dir.join("store.json"), bytes)?;
            Ok(StoreWrite::Written)
        })
    );
    replacement.run_timers();
    assert_eq!(notices(&mut replacement), ["flushed"]);
    assert_eq!(run(&mut old, "late", ""), ["h7/store_io"]);
    book.begin_drain();
    assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("stale write")));
}

#[test]
fn an_unreadable_store_is_not_replaced() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("plugin-data/p");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("store.json"), "{").unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"h7.command("save", "", function(_, ctx)
  local ok, err = h7.store.set("k", "changed")
  assert(ok == false and err.code == "h7/store_io")
  ok, err = h7.store.flush():await()
  assert(ok == false and err.code == "h7/store_io")
  ctx.notify("ok")
end)"#,
    )
    .unwrap();
    let mut scripts = load(home.path());
    assert_eq!(run(&mut scripts, "save", ""), ["ok"]);
    assert_eq!(fs::read_to_string(dir.join("store.json")).unwrap(), "{");
}

#[test]
fn a_flush_joins_the_write_in_progress_until_another_change() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"h7.command("save", "", function(arg, ctx)
  if arg ~= "join" then assert(h7.store.set("k", arg)) end
  local ok, err = h7.store.flush():await()
  ctx.notify(arg .. " " .. (ok and "ok" or err.code))
end)"#,
    )
    .unwrap();
    let book = StoreBook::new(home.path());
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.path().into()],
        store: Some(book.clone()),
        ..Setup::default()
    });
    assert!(run(&mut scripts, "save", "first").is_empty());
    // Make the next change while the first snapshot is outside the lock.
    assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, data| {
        assert!(run(&mut scripts, "save", "join").is_empty());
        assert!(run(&mut scripts, "save", "last").is_empty());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(data)?["data"]["k"],
            "first"
        );
        Err(io::Error::other("write failed"))
    }));
    book.begin_drain();
    assert!(book.write_next(Duration::ZERO, Duration::ZERO, |_, data| {
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(data)?["data"]["k"],
            "last"
        );
        Ok(StoreWrite::Written)
    }));
    // Both results arrived before this runtime got another turn.
    scripts.run_timers();
    assert_eq!(
        notices(&mut scripts),
        ["first h7/store_io", "join h7/store_io", "last ok"]
    );
    assert!(scripts.next_timer().is_none());
}

#[test]
fn a_library_function_uses_its_callers_store() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("lib.luau"),
        r#"local s = h7.store
assert(s.set("who", "library"))
h7.command("lib", "lib", function(args, ctx) ctx.notify(s.get("who")) end)
return {swap = function(value)
  local old = s.get("who")
  assert(s.set("who", value))
  return old
end}"#,
    )
    .unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"local lib = h7.require("lib")
h7.command("swap", "swap", function(args, ctx)
  assert(h7.store.set("who", "caller"))
  ctx.notify(lib.swap("new"))
  ctx.notify(h7.store.get("who"))
end)"#,
    )
    .unwrap();
    let mut scripts = load(home.path());
    assert_eq!(run(&mut scripts, "swap", ""), ["caller", "new"]);
    assert_eq!(run(&mut scripts, "lib", ""), ["library"]);
}

#[test]
fn a_book_is_shared_across_runtimes_but_separates_home_and_each_folder() {
    let home = tempfile::tempdir().unwrap();
    let book = StoreBook::new(home.path());
    let runtime = |name: &str| {
        let folder = (name != "home").then(|| home.path().join(name));
        let dirs = home.path().join("scripts");
        let dir = folder
            .as_ref()
            .map_or_else(|| dirs.clone(), |f| f.join(".h7").join("scripts"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("p.luau"),
            r#"h7.command("swap", "swap", function(args, ctx)
  ctx.notify(tostring(h7.store.get("k")))
  assert(h7.store.set("k", args))
end)"#,
        )
        .unwrap();
        Scripts::load_with(Setup {
            dirs: vec![dirs],
            folder_only: folder.is_some(),
            folder,
            store: Some(book.clone()),
            ..Setup::default()
        })
    };
    for name in ["home", "one", "two"] {
        assert_eq!(run(&mut runtime(name), "swap", name), ["nil"]);
    }
    for name in ["home", "one", "two"] {
        assert_eq!(run(&mut runtime(name), "swap", "new"), [name]);
    }
}

#[test]
fn without_a_book_the_store_is_in_memory_and_flush_succeeds() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("p.luau"),
        r#"h7.command("save", "save", function(args, ctx)
  assert(h7.store.set("k", "stored"))
  local ok, err = h7.store.flush():await()
  assert(ok == true and err == nil)
  ctx.notify(h7.store.get("k"))
end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![home.path().into()]);
    assert_eq!(run(&mut scripts, "save", ""), ["stored"]);
}
