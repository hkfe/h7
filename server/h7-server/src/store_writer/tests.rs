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
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.join("scripts")],
        store: Some(book.clone()),
        ..Setup::default()
    });
    let output = scripts.take_output();
    assert!(output.is_empty(), "{output:?}");
    (scripts, book)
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
fn writes_half_a_second_after_the_last_change() {
    let (home, mut scripts, book) = setup();
    let path = home.path().join(FILE);
    let writer = StoreWriter::start(book).unwrap();
    put(&mut scripts, "first");
    sleep(Duration::from_millis(200));
    let last = Instant::now();
    put(&mut scripts, "last");
    while !path.exists() {
        assert!(last.elapsed() < Duration::from_millis(1600));
        sleep(Duration::from_millis(10));
    }
    assert!(last.elapsed() >= Duration::from_millis(450));
    assert_eq!(read(&path), json!({"version": 0, "data": {"k": "last"}}));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    writer.drain();
}

#[test]
fn continuous_changes_still_reach_disk_after_two_seconds() {
    let (home, mut scripts, book) = setup();
    let path = home.path().join(FILE);
    let writer = StoreWriter::start(book).unwrap();
    let start = Instant::now();
    let mut n = 0;
    while !path.exists() {
        assert!(start.elapsed() < Duration::from_secs(3));
        n += 1;
        put(&mut scripts, &n.to_string());
        sleep(Duration::from_millis(80));
    }
    assert!(start.elapsed() >= Duration::from_millis(1900));
    put(&mut scripts, "final");
    writer.drain();
    assert_eq!(read(&path)["data"]["k"], "final");
}

#[test]
fn shutdown_drains_every_store_and_a_fresh_book_reads_the_last_value() {
    let (home, mut scripts, book) = setup();
    let writer = StoreWriter::start(book).unwrap();
    put(&mut scripts, "first");
    assert!(scripts.run_command("other", "second", None));
    put(&mut scripts, "last");
    writer.drain();
    assert_eq!(
        read(&home.path().join("plugin-data/q/store.json"))["data"]["k"],
        "second"
    );
    let (mut fresh, _) = load(home.path());
    assert_eq!(notice(&mut fresh, "read"), "last");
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
    StoreWriter::start(book).unwrap().drain();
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
fn purge_removes_the_directory_and_forgets_the_cached_value() {
    let (home, mut scripts, book) = setup();
    let dir = home.path().join("plugin-data/p");
    put(&mut scripts, "gone");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".purge"), "").unwrap();
    fs::write(dir.join("extra"), "gone too").unwrap();
    StoreWriter::start(book).unwrap().drain();
    assert!(!dir.exists());
    assert_eq!(notice(&mut scripts, "read"), "nil");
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
    writer.drain();
}
