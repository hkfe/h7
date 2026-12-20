//! The server writer, driven by a plugin in a temporary H7 home.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use h7_lua::{Scripts, Setup, StoreBook, UiPiece};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::StoreWriter;

/// The store of the plugin that runs `put`.
const FILE: &str = "plugin-data/p/store.json";

/// A fresh runtime and book. A second call reads the first one's stores from disk.
fn load(home: &Path) -> (Scripts, StoreBook) {
    let book = StoreBook::new(home);
    (home_runtime(home, book.clone()), book)
}

/// A new runtime in the same server still shares its book.
fn home_runtime(home: &Path, book: StoreBook) -> Scripts {
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.join("scripts")],
        store: Some(book),
        ..Setup::default()
    });
    let output = scripts.take_output();
    assert!(output.is_empty(), "{output:?}");
    scripts
}

/// The test plugins. Neither touches its store until a command runs.
fn setup() -> (TempDir, Scripts, StoreBook) {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("scripts");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("p.luau"),
        r#"h7.command("put", "", function(arg) assert(h7.store.set("k", arg)) end)
h7.command("read", "", function(_, ctx) ctx.notify(tostring(h7.store.get("k"))) end)
h7.command("capture", "", function()
  local old = assert(h7.store.get("k"))
  h7.after(0, function()
    local ok, err = h7.store.set("k", old)
    assert(ok == false and err.code == "h7/store_io")
  end)
end)
h7.command("flush", "", function(_, ctx)
  local ok, err = h7.store.flush():await()
  ctx.notify(tostring(ok) .. " " .. tostring(err and err.code))
end)"#,
    )
    .unwrap();
    fs::write(
        dir.join("q.luau"),
        r#"h7.command("other", "", function(arg) assert(h7.store.set("k", arg)) end)"#,
    )
    .unwrap();
    let (scripts, book) = load(home.path());
    (home, scripts, book)
}

/// Changes `k` without explicitly flushing.
fn put(scripts: &mut Scripts, arg: &str) {
    assert!(scripts.run_command("put", arg, None));
    let output = scripts.take_output();
    assert!(output.is_empty(), "{output:?}");
}

/// The command's one notice, waking for timers as the host does.
fn notice(scripts: &mut Scripts, command: &str) -> String {
    assert!(scripts.run_command(command, "", None));
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let output = scripts.take_output();
        if !output.is_empty() {
            assert_eq!(output.len(), 1, "{output:?}");
            let UiPiece::Notice { text, .. } = &output[0].piece else {
                panic!("{output:?}");
            };
            assert_eq!(scripts.next_timer(), None);
            return text.clone();
        }
        let due = scripts.next_timer().expect("a flush must wake the host");
        assert!(due <= until && Instant::now() < until, "flush timed out");
        sleep(due.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        if scripts.next_timer().is_some_and(|due| due <= now) {
            scripts.run_timers();
        }
    }
}

/// The whole store on disk, including the version.
fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn writes_without_an_explicit_flush() {
    let (home, mut scripts, book) = setup();
    let path = home.path().join(FILE);
    let writer = StoreWriter::start(book).unwrap();
    put(&mut scripts, "last");
    let until = Instant::now() + Duration::from_secs(3);
    while !path.exists() {
        assert!(Instant::now() < until, "store write timed out");
        sleep(Duration::from_millis(10));
    }
    assert_eq!(read(&path), json!({"version": 0, "data": {"k": "last"}}));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(writer.drain());
}

#[test]
fn shutdown_drains_every_store_and_a_fresh_book_reads_the_last_value() {
    let (home, mut scripts, book) = setup();
    let writer = StoreWriter::start(book).unwrap();
    put(&mut scripts, "first");
    assert!(scripts.run_command("other", "second", None));
    put(&mut scripts, "last");
    assert!(writer.drain());
    assert_eq!(
        read(&home.path().join("plugin-data/q/store.json"))["data"]["k"],
        "second"
    );
    let (mut fresh, _) = load(home.path());
    assert_eq!(notice(&mut fresh, "read"), "last");
}

#[test]
fn shutdown_reports_a_store_it_cannot_write() {
    let (home, mut scripts, book) = setup();
    put(&mut scripts, "blocked");
    fs::create_dir_all(home.path().join(FILE)).unwrap();
    assert!(!StoreWriter::start(book).unwrap().drain());
}

#[test]
fn a_timeout_stops_the_queue_without_waiting_for_the_writer() {
    use std::sync::mpsc;

    let (_home, mut scripts, book) = setup();
    put(&mut scripts, "queued");
    let (release, stalled) = mpsc::channel();
    let (stop, stopped) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = stalled.recv();
        let _ = stop.send(());
    });
    let writer = StoreWriter {
        book: book.clone(),
        thread,
        stopped,
    };
    assert!(!writer.drain_until(Instant::now(), |_| panic!("log may be locked")));
    release.send(()).unwrap();
    assert!(!book.write_next(Duration::ZERO, Duration::ZERO, |_, _| panic!("late write")));
}

#[test]
fn a_full_store_keeps_its_number_and_byte_count_across_restart() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("scripts");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("p.luau"),
        r#"local s = h7.store
h7.command("fill", "", function()
  assert(s.set("n", 1e-23))
  assert(s.set("pad", string.rep("x", s.usage().quota - #'{"n":1e-23,"pad":""}')))
end)
h7.command("check", "", function(_, ctx)
  assert(s.get("n") == 1e-23)
  assert(s.usage().bytes == s.usage().quota)
  ctx.notify("ok")
end)"#,
    )
    .unwrap();
    let (mut scripts, book) = load(home.path());
    assert!(scripts.run_command("fill", "", None));
    assert_eq!(notice(&mut scripts, "check"), "ok");
    assert!(StoreWriter::start(book).unwrap().drain());
    let (mut fresh, _) = load(home.path());
    assert_eq!(notice(&mut fresh, "check"), "ok");
}

#[test]
fn folder_data_reloads_under_its_folder_hash() {
    let (home, mut global, book) = setup();
    let folder = home.path().join("project");
    let scripts = folder.join(".h7/scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::copy(home.path().join("scripts/p.luau"), scripts.join("p.luau")).unwrap();
    let runtime = |store| {
        Scripts::load_with(Setup {
            folder: Some(folder.clone()),
            folder_only: true,
            store: Some(store),
            ..Setup::default()
        })
    };
    put(&mut global, "home");
    put(&mut runtime(book.clone()), "folder");
    assert!(StoreWriter::start(book).unwrap().drain());
    let folders = home.path().join("plugin-data/@folders");
    let hash = fs::read_dir(folders)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(read(&hash.join("p/store.json"))["data"]["k"], "folder");
    assert_eq!(read(&home.path().join(FILE))["data"]["k"], "home");
    let mut fresh = runtime(StoreBook::new(home.path()));
    assert_eq!(notice(&mut fresh, "read"), "folder");
}

#[test]
fn a_purge_during_debounce_discards_the_first_write_and_cached_value() {
    let (home, mut scripts, book) = setup();
    let dir = home.path().join("plugin-data/p");
    // Hold off starting the writer until h7pkg has created the marker.
    put(&mut scripts, "gone");
    assert!(!dir.exists());
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".purge"), "first").unwrap();
    fs::write(dir.join("extra"), "gone too").unwrap();
    assert!(StoreWriter::start(book).unwrap().drain());
    assert!(!dir.exists());
    assert_eq!(notice(&mut scripts, "read"), "nil");
}

#[test]
fn an_old_timer_cannot_restore_purged_data_before_reload() {
    for reinstalled in [false, true] {
        let (home, mut old, book) = setup();
        let writer = StoreWriter::start(book.clone()).unwrap();
        put(&mut old, "old");
        assert_eq!(notice(&mut old, "flush"), "true nil");
        assert!(old.run_command("capture", "", None));
        let dir = home.path().join("plugin-data/p");
        fs::write(dir.join(".purge"), "removed").unwrap();

        if reinstalled {
            // Another runtime has already consumed the marker.
            let mut fresh = home_runtime(home.path(), book);
            put(&mut fresh, "new");
            assert_eq!(notice(&mut fresh, "flush"), "true nil");
            assert!(!dir.join(".purge").exists());
        }

        assert!(old.run_timers());
        let output = old.take_output();
        assert!(writer.drain());
        assert!(output.is_empty(), "{output:?}");
        if reinstalled {
            assert_eq!(read(&home.path().join(FILE))["data"]["k"], "new");
        } else {
            assert!(!dir.exists());
        }
    }
}

#[test]
fn a_reinstalled_plugin_starts_empty_and_keeps_its_first_write() {
    for read_first in [true, false] {
        let (home, mut scripts, book) = setup();
        let writer = StoreWriter::start(book.clone()).unwrap();
        put(&mut scripts, "old");
        assert_eq!(notice(&mut scripts, "flush"), "true nil");
        drop(scripts);
        let dir = home.path().join("plugin-data/p");
        fs::write(dir.join(".purge"), "").unwrap();
        fs::write(dir.join("extra"), "old").unwrap();

        let mut replacement = home_runtime(home.path(), book);
        if read_first {
            assert_eq!(notice(&mut replacement, "read"), "nil");
        }
        put(&mut replacement, "new");
        assert_eq!(notice(&mut replacement, "flush"), "true nil");
        assert!(writer.drain());
        assert!(!dir.join("extra").exists());
        let (mut fresh, _) = load(home.path());
        assert_eq!(notice(&mut fresh, "read"), "new");
    }
}

#[test]
fn flushing_a_clean_cached_store_honours_a_purge() {
    let (home, mut scripts, book) = setup();
    let dir = home.path().join("plugin-data/p");
    let writer = StoreWriter::start(book).unwrap();
    put(&mut scripts, "gone");
    assert_eq!(notice(&mut scripts, "flush"), "true nil");
    fs::write(dir.join(".purge"), "").unwrap();
    assert_eq!(notice(&mut scripts, "flush"), "false h7/store_io");
    assert!(!dir.exists());
    assert_eq!(notice(&mut scripts, "read"), "nil");
    assert!(writer.drain());
}

#[cfg(unix)]
#[test]
fn flush_reports_a_directory_it_cannot_open_for_sync() {
    use std::os::unix::fs::PermissionsExt;

    let (home, mut scripts, book) = setup();
    let dir = home.path().join("plugin-data/p");
    fs::create_dir_all(&dir).unwrap();
    put(&mut scripts, "saved");
    // Allow creating and renaming a file, but not opening its directory
    // for reading. A privileged user may still be able to open it.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
    let readable = fs::File::open(&dir).is_ok();
    let writer = StoreWriter::start(book).unwrap();
    let result = notice(&mut scripts, "flush");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(read(&home.path().join(FILE))["data"]["k"], "saved");
    let expected = if readable {
        "true nil"
    } else {
        "false h7/store_io"
    };
    assert_eq!(result, expected);
    assert_eq!(notice(&mut scripts, "flush"), "true nil");
    assert!(writer.drain());
}

#[test]
fn flush_resumes_after_the_write_and_reports_io_errors() {
    let (home, mut scripts, book) = setup();
    let path = home.path().join(FILE);
    let writer = StoreWriter::start(book).unwrap();
    put(&mut scripts, "saved");
    assert_eq!(notice(&mut scripts, "flush"), "true nil");
    assert_eq!(read(&path)["data"]["k"], "saved");
    // Neither Unix nor Windows can rename a file over a directory.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    put(&mut scripts, "blocked");
    assert_eq!(notice(&mut scripts, "flush"), "false h7/store_io");
    // The failed write stays dirty. The same value can be flushed again.
    fs::remove_dir(&path).unwrap();
    assert_eq!(notice(&mut scripts, "flush"), "true nil");
    assert_eq!(read(&path)["data"]["k"], "blocked");
    assert!(writer.drain());
}
