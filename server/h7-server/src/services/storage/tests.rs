#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Mutex, mpsc};

use serde_json::{Map, json};

use super::book::{DiskPersist, HomeV1, NoV1};
use super::*;
use crate::services::FakeTargets;
use crate::services::api::StoreType;

#[derive(Default)]
struct Seen(Mutex<Vec<String>>);

impl Notices for Seen {
    fn notice(&self, text: String, _level: Level) {
        self.0.lock().unwrap().push(text);
    }
}

/// Files in memory. `full` makes every save fail as a full disk does.
/// `hold` makes the next save say so on `entered` and wait for `go`.
/// `broken` makes every load fail.
#[derive(Default)]
struct Mem {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    full: Mutex<bool>,
    broken: Mutex<bool>,
    hold: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl Mem {
    fn json(&self, plugin: &str) -> Option<Json> {
        let files = self.files.lock().unwrap();
        files
            .get(plugin)
            .map(|b| serde_json::from_slice(b).unwrap())
    }
}

impl Persist for Mem {
    fn load(&self, plugin: &str) -> io::Result<Option<Vec<u8>>> {
        if *self.broken.lock().unwrap() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(self.files.lock().unwrap().get(plugin).cloned())
    }

    fn save(&self, plugin: &str, bytes: &[u8]) -> io::Result<()> {
        if *self.full.lock().unwrap() {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let hold = self.hold.lock().unwrap().take();
        if let Some((entered, go)) = hold {
            entered.send(()).unwrap();
            go.recv().unwrap();
        }
        self.files
            .lock()
            .unwrap()
            .insert(plugin.into(), bytes.to_vec());
        Ok(())
    }

    fn plugins(&self) -> io::Result<Vec<String>> {
        Ok(self.files.lock().unwrap().keys().cloned().collect())
    }
}

#[derive(Default)]
struct V1 {
    store: Map<String, Json>,
    meta: BTreeMap<String, Map<String, Json>>,
}

impl V1Data for V1 {
    fn store(&self, _plugin: &str) -> Map<String, Json> {
        self.store.clone()
    }

    fn chat_meta(&self, _plugin: &str) -> BTreeMap<String, Map<String, Json>> {
        self.meta.clone()
    }
}

fn atom(base: &str, optional: bool) -> StoreType {
    StoreType::Atom {
        base: base.into(),
        list: false,
        optional,
    }
}

fn store(scope: &str, version: u32, schema: StoreType, record: bool, inherit: bool) -> Store {
    Store {
        scope: scope.into(),
        version,
        schema,
        record,
        inherit,
    }
}

/// The plugin `demo`'s stores.
fn stores() -> BTreeMap<String, Store> {
    let title = StoreType::Table(BTreeMap::from([
        ("title".into(), atom("string", false)),
        ("off".into(), atom("boolean", true)),
    ]));
    BTreeMap::from([
        (
            "seen".into(),
            store("global", 1, atom("number", false), false, false),
        ),
        (
            "notes".into(),
            store("global", 1, atom("any", false), false, false),
        ),
        ("titles".into(), store("thread", 1, title, true, true)),
        (
            "marks".into(),
            store("thread", 1, atom("string", false), false, false),
        ),
        (
            "pins".into(),
            store("folder", 1, atom("boolean", false), true, false),
        ),
    ])
}

/// Chats whose ids move, as Workspace resolves them: a moved id gives
/// the new one.
#[derive(Default)]
struct Chats {
    fake: FakeTargets,
    moved: Mutex<BTreeMap<String, String>>,
}

impl Targets for Chats {
    fn chat(&self, lua: &Lua, target: &Value) -> Option<String> {
        let id = self.fake.chat(lua, target)?;
        Some(self.moved.lock().unwrap().get(&id).cloned().unwrap_or(id))
    }

    fn chat_pending(&self, lua: &Lua, target: &Value) -> bool {
        self.fake.chat_pending(lua, target)
    }

    fn folder(&self, lua: &Lua, target: &Value) -> Option<std::path::PathBuf> {
        self.fake.folder(lua, target)
    }

    fn folder_key(&self, folder: &std::path::Path) -> String {
        self.fake.folder_key(folder)
    }

    fn in_workspace(&self, folder: &std::path::Path) -> bool {
        self.fake.in_workspace(folder)
    }
}

struct Vm {
    lua: Lua,
    host: Arc<StorageService>,
    mem: Arc<Mem>,
    seen: Arc<Seen>,
    chats: Arc<Chats>,
}

impl Vm {
    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn fails(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }

    fn notices(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.0.lock().unwrap())
    }

    /// A fresh VM of the same plugin over the same files, as after a
    /// restart.
    fn restart(&self, stores: BTreeMap<String, Store>, v1: V1) -> Vm {
        vm_with(Arc::clone(&self.mem), stores, 1 << 20, v1)
    }

    /// Chat `from` is now `to`, as the server tells it.
    fn move_chat(&self, from: &str, to: &str) {
        (self.chats.moved.lock().unwrap()).insert(from.into(), to.into());
        self.host.chat_moved(from, to);
    }

    /// `demo`'s byte count, and what counting its data again gives.
    fn bytes(&self) -> (u64, u64) {
        let books = self.host.books();
        let book = &books["demo"];
        let file = book.file.clone();
        (book.bytes, Book::new(0, book.stores.clone(), file).bytes)
    }
}

fn vm() -> Vm {
    vm_with(Arc::default(), stores(), 1 << 20, V1::default())
}

/// A VM of plugin `demo` with `Storage` as `h7:GetService("Storage")`
/// gives it, and a session `s` (chat c1, folder /work/a).
fn vm_with(mem: Arc<Mem>, stores: BTreeMap<String, Store>, quota: u64, v1: V1) -> Vm {
    let lua = Lua::new();
    let seen = Arc::new(Seen::default());
    let chats = Arc::new(Chats {
        fake: FakeTargets {
            aliases: BTreeMap::from([("old-c1".into(), "c1".into())]),
        },
        ..Chats::default()
    });
    let host = Arc::new(StorageService::new(
        mem.clone(),
        Arc::new(v1),
        chats.clone(),
        seen.clone(),
    ));
    host.open("demo", quota, stores);
    let grant = Arc::new(Grant::new("demo"));
    let t = lua.create_table().unwrap();
    macro_rules! method {
        ($name:literal, $args:ty, |$lua:ident, $h:ident, $g:ident, $a:pat_param| $body:expr) => {{
            let ($h, $g) = (Arc::clone(&host), Arc::clone(&grant));
            let f = lua
                .create_function(move |$lua, (_this, $a): (Value, $args)| $body)
                .unwrap();
            t.set($name, f).unwrap();
        }};
    }
    method!("GetStore", String, |lua, h, g, name| h
        .get_store(lua, &g, name));
    method!("GetRecord", String, |lua, h, g, name| h
        .get_record(lua, &g, name));
    method!(
        "Migrate",
        (String, f64, Function),
        |lua, h, g, (s, v, f)| { h.migrate(lua, &g, s, v, f) }
    );
    method!("Usage", (), |lua, h, g, _a| h.usage(lua, &g));
    lua.globals().set("Storage", t).unwrap();
    lua.load(
        r#"s = { ChatId = "c1", Folder = "/work/a" }; s2 = { ChatId = "c2", Folder = "/work/b" }"#,
    )
    .exec()
    .unwrap();
    Vm {
        lua,
        host,
        mem,
        seen,
        chats,
    }
}

#[test]
fn a_global_store_gets_sets_updates_lists_and_removes() {
    let vm = vm();
    vm.run(
        r#"
        local seen = Storage:GetStore("seen")
        assert(seen:Get("runs") == nil)
        assert(seen:Set("runs", 1) == true)
        assert(seen:Update("runs", function(old) return old + 1 end))
        assert(seen:Get("runs") == 2)
        seen:Set("a.x", 1); seen:Set("a.y", 1); seen:Set("b", 1)
        local keys = seen:Keys("a.")
        assert(#keys == 2 and keys[1] == "a.x" and keys[2] == "a.y", table.concat(keys, ","))
        assert(#seen:Keys() == 4)
        seen:Update("b", function() return nil end)
        seen:Remove("a.x")
        assert(seen:Get("b") == nil and seen:Get("a.x") == nil)
        "#,
    );
}

#[test]
fn values_are_copies() {
    let vm = vm();
    vm.run(
        r#"
        local notes = Storage:GetStore("notes")
        local t = { list = { 1, 2 } }
        notes:Set("n", t)
        t.list[1] = 99
        local got = notes:Get("n")
        assert(got.list[1] == 1)
        got.list[2] = 99
        assert(notes:Get("n").list[2] == 2)
        "#,
    );
}

#[test]
fn a_value_the_schema_refuses_is_not_written() {
    let vm = vm();
    vm.run(
        r#"
        local seen = Storage:GetStore("seen")
        seen:Set("runs", 1)
        local ok, err = seen:Set("runs", "many")
        assert(ok == false and err.code == "h7/store_schema", err and err.message)
        assert(err.message == "seen: expected a number, found a string", err.message)
        assert(seen:Get("runs") == 1)
        local titles = Storage:GetRecord("titles")
        ok, err = titles:Set(s, { title = 3 })
        assert(not ok and err.message == "titles: title: expected a string, found a number", err.message)
        ok, err = Storage:GetStore("notes"):Set("f", { f = print })
        assert(not ok and err.code == "h7/store_schema")
        "#,
    );
}

#[test]
fn the_quota_covers_all_stores() {
    // notes.a costs 40 bytes, seen.b 30, notes.c would cost 50.
    let vm = vm_with(Arc::default(), stores(), 100, V1::default());
    vm.run(
        r#"
        local notes = Storage:GetStore("notes")
        assert(notes:Set("a", string.rep("x", 20)))
        local ok, err = Storage:GetStore("seen"):Set("b", 1234567890123)
        assert(ok, err and err.message)
        ok, err = notes:Set("c", string.rep("y", 30))
        assert(ok == false and err.code == "h7/store_quota", err and err.message)
        assert(notes:Get("c") == nil and notes:Get("a") == string.rep("x", 20))
        local u = Storage:Usage()
        assert(u.Quota == 100 and u.Bytes == 70, u.Bytes)
        assert(notes:Set("a", "x"))
        assert(Storage:Usage().Bytes < u.Bytes)
        "#,
    );
}

#[test]
fn thread_and_folder_stores_are_narrowed_first() {
    let vm = vm();
    let err = vm.fails(r#"Storage:GetStore("marks"):Get("k")"#);
    assert!(
        err.contains("marks is a thread store: narrow it with For first"),
        "{err}"
    );
    let err = vm.fails(r#"Storage:GetStore("seen"):For(s)"#);
    assert!(err.contains("seen is a global store"), "{err}");
    let err = vm.fails(r#"Storage:GetStore("titles")"#);
    assert!(err.contains("use GetRecord"), "{err}");
    let err = vm.fails(r#"Storage:GetRecord("seen")"#);
    assert!(err.contains("use GetStore"), "{err}");
    let err = vm.fails(r#"Storage:GetStore("nope")"#);
    assert!(
        err.contains("h7/bad_argument: nope is not a declared store"),
        "{err}"
    );
    vm.run(
        r#"
        local marks = Storage:GetStore("marks")
        marks:For(s):Set("k", "one")
        assert(marks:For("c1"):Get("k") == "one")
        -- an alias of c1 is c1
        assert(marks:For("old-c1"):Get("k") == "one")
        assert(marks:For(s2):Get("k") == nil)
        local pins = Storage:GetRecord("pins")
        pins:Set(s, true)
        assert(pins:Get("/WORK/A/") == true)
        assert(pins:Get(s2) == nil)
        "#,
    );
}

#[test]
fn a_watch_is_live() {
    let vm = vm();
    vm.run(
        r#"
        local seen = Storage:GetStore("seen")
        local w = seen:Watch("runs")
        assert(w:Get() == nil)
        seen:Set("runs", 5)
        assert(w:Get() == 5)
        local titles = Storage:GetRecord("titles")
        local t = titles:Watch(s)
        titles:Set(s, { title = "x" })
        assert(t:Get().title == "x")
        "#,
    );
}

#[test]
fn a_fork_copies_inherited_thread_stores_and_a_moved_chat_keeps_its_data() {
    let vm = vm();
    vm.run(
        r#"
        Storage:GetRecord("titles"):Set(s, { title = "t" })
        Storage:GetStore("marks"):For(s):Set("k", "v")
        "#,
    );
    vm.host.forked("c1", "c9");
    vm.run(
        r#"
        assert(Storage:GetRecord("titles"):Get("c9").title == "t")
        assert(Storage:GetStore("marks"):For("c9"):Get("k") == nil)
        "#,
    );
    vm.host.chat_moved("c1", "c5");
    vm.run(
        r#"
        assert(Storage:GetRecord("titles"):Get("c1") == nil)
        assert(Storage:GetRecord("titles"):Get("c5").title == "t")
        assert(Storage:GetStore("marks"):For("c5"):Get("k") == "v")
        "#,
    );
}

#[test]
fn writes_reach_the_file_and_a_full_disk_keeps_memory_and_the_old_file() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 1)"#);
    assert!(vm.host.write_due().is_empty());
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["seen"]["targets"][""]["runs"],
        json!({"v": 1, "d": 1})
    );

    *vm.mem.full.lock().unwrap() = true;
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 2)"#);
    let failed = vm.host.write_due();
    assert_eq!(failed.len(), 1);
    assert!(h7_core::atomic::is_disk_full(&failed[0].1));
    // The old file, and the new value in memory.
    assert_eq!(vm.mem.json("demo").unwrap(), file);
    vm.run(r#"assert(Storage:GetStore("seen"):Get("runs") == 2)"#);

    // Room again: the next call writes it.
    *vm.mem.full.lock().unwrap() = false;
    assert!(vm.host.write_due().is_empty());
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(file["stores"]["seen"]["targets"][""]["runs"]["d"], json!(2));
    // Nothing changed since: nothing to write.
    *vm.mem.full.lock().unwrap() = true;
    assert!(vm.host.write_due().is_empty());
}

#[test]
fn an_unreadable_file_turns_storage_off_and_is_never_written() {
    let mem = Arc::new(Mem::default());
    mem.files
        .lock()
        .unwrap()
        .insert("demo".into(), b"{not json".to_vec());
    let vm = vm_with(mem, stores(), 1 << 20, V1::default());
    assert!(vm.notices()[0].starts_with("demo: h7/store_off: its storage.json cannot be read"));
    // Off: reads as empty, refuses writes, never raises.
    vm.run(
        r#"
        local seen = Storage:GetStore("seen")
        local ok, err = seen:Set("runs", 1)
        assert(not ok and err.code == "h7/store_off", err and err.code)
        assert(seen:Get("runs") == nil)
        assert(#seen:Keys() == 0)
        seen:Remove("runs")
        "#,
    );
    assert!(vm.host.write_due().is_empty());
    assert_eq!(vm.mem.files.lock().unwrap()["demo"], b"{not json");
}

/// `seen` at version 1 holding `runs = 3`, then the plugin bumps it to 2.
fn bumped() -> Vm {
    let vm = vm();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 3)"#);
    vm.host.write_due();
    let mut stores = stores();
    stores.get_mut("seen").unwrap().version = 2;
    vm.restart(stores, V1::default())
}

#[test]
fn a_value_from_an_older_version_is_migrated_when_read_and_kept() {
    let vm = bumped();
    vm.run(
        r#"
        calls = 0
        Storage:Migrate("seen", 1, function(old) calls += 1; return old * 10 end)
        local seen = Storage:GetStore("seen")
        assert(seen:Get("runs") == 30)
        assert(seen:Get("runs") == 30)
        assert(calls == 1)
        "#,
    );
    vm.host.write_due();
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["seen"]["targets"][""]["runs"],
        json!({"v": 2, "d": 30})
    );
}

#[test]
fn a_failed_or_missing_migration_turns_the_store_off_and_keeps_the_data() {
    let cases = [
        ("", "no migration from version 1"),
        (
            r#"Storage:Migrate("seen", 1, function() error("bad") end)"#,
            "the migration from version 1 failed",
        ),
        (
            r#"Storage:Migrate("seen", 1, function() return "x" end)"#,
            "a migrated value does not fit the schema: expected a number",
        ),
    ];
    for (migrate, why) in cases {
        let vm = bumped();
        vm.run(migrate);
        vm.run(r#"assert(Storage:GetStore("seen"):Get("runs") == nil)"#);
        let notices = vm.notices();
        assert!(
            notices[0].starts_with("demo: h7/store_off: seen is off") && notices[0].contains(why),
            "{notices:?}"
        );
        // Off: reads as empty and refuses writes, with no error raised,
        // and Update never runs its function; other stores still work.
        vm.run(
            r#"
            local seen = Storage:GetStore("seen")
            local ok, err = seen:Set("x", 1)
            assert(not ok and err.code == "h7/store_off", err and err.code)
            local ran = false
            ok, err = seen:Update("runs", function(old) ran = true; return 1 end)
            assert(not ok and err.code == "h7/store_off" and not ran)
            assert(#seen:Keys() == 0)
            seen:Remove("runs")
            "#,
        );
        vm.run(r#"assert(Storage:GetStore("notes"):Set("x", 1))"#);
        vm.host.write_due();
        let file = vm.mem.json("demo").unwrap();
        assert_eq!(
            file["stores"]["seen"]["targets"][""]["runs"],
            json!({"v": 1, "d": 3})
        );
    }
}

#[test]
fn migrate_takes_a_declared_store_and_an_older_version_once() {
    let vm = bumped();
    let f = "function(v) return v end";
    for (call, want) in [
        (
            format!(r#"Storage:Migrate("nope", 1, {f})"#),
            "nope is not a declared store",
        ),
        (
            format!(r#"Storage:Migrate("seen", 2, {f})"#),
            "a migration starts from 0 to 1",
        ),
        (
            format!(r#"Storage:Migrate("seen", 0.5, {f})"#),
            "a migration starts from 0 to 1",
        ),
    ] {
        let err = vm.fails(&call);
        assert!(err.contains(want), "{err}");
    }
    vm.run(&format!(r#"Storage:Migrate("seen", 1, {f})"#));
    let err = vm.fails(&format!(r#"Storage:Migrate("seen", 1, {f})"#));
    assert!(
        err.contains("has a migration from version 1 already"),
        "{err}"
    );
}

#[test]
fn a_migration_from_zero_takes_in_v1_data_once() {
    let v1 = V1 {
        store: Map::from_iter([
            ("runs".to_string(), json!(4)),
            ("other".to_string(), json!("x")),
        ]),
        meta: BTreeMap::from([(
            "c1".to_string(),
            Map::from_iter([("title".to_string(), json!("old title"))]),
        )]),
    };
    let vm = vm_with(Arc::default(), stores(), 1 << 20, v1);
    vm.run(
        r#"
        Storage:Migrate("notes", 0, function(old) return { v1 = old } end)
        Storage:Migrate("titles", 0, function(old) return { title = old.title } end)
        local notes = Storage:GetStore("notes")
        assert(#notes:Keys() == 2)
        assert(notes:Get("runs").v1 == 4)
        assert(Storage:GetRecord("titles"):Get(s).title == "old title")
        -- A store with no migration from 0 takes in nothing.
        assert(Storage:GetStore("seen"):Get("runs") == nil)
        notes:Remove("other")
        "#,
    );
    vm.host.write_due();
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(file["stores"]["notes"]["imported"], json!(true));
    assert_eq!(
        file["stores"]["notes"]["targets"][""]["runs"],
        json!({"v": 1, "d": {"v1": 4}})
    );
    assert_eq!(file["stores"]["notes"]["targets"][""]["other"], Json::Null);

    // After a restart the removed key does not come back.
    let v1 = V1 {
        store: Map::from_iter([("other".to_string(), json!("x"))]),
        ..V1::default()
    };
    let vm = vm.restart(stores(), v1);
    vm.run(
        r#"
        Storage:Migrate("notes", 0, function(old) return { v1 = old } end)
        assert(Storage:GetStore("notes"):Get("other") == nil)
        "#,
    );
}

#[test]
fn close_writes_then_forgets_the_plugin() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 1)"#);
    *vm.mem.full.lock().unwrap() = true;
    assert!(vm.host.close("demo").is_err());
    // Kept for a later try.
    vm.run(r#"assert(Storage:GetStore("seen"):Get("runs") == 1)"#);
    *vm.mem.full.lock().unwrap() = false;
    vm.host.close("demo").unwrap();
    assert_eq!(
        vm.mem.json("demo").unwrap()["stores"]["seen"]["targets"][""]["runs"]["d"],
        json!(1)
    );
    let err = vm.fails(r#"Storage:GetStore("seen")"#);
    assert!(err.contains("demo has no storage open"), "{err}");
}

#[test]
fn without_v1_data_a_migration_from_zero_takes_in_nothing() {
    let host = StorageService::new(
        Arc::new(Mem::default()),
        Arc::new(NoV1),
        Arc::new(FakeTargets::default()),
        Arc::new(Seen::default()),
    );
    host.open("demo", 1 << 20, stores());
    let lua = Lua::new();
    let grant = Grant::new("demo");
    let f = lua.load("function(old) return old end").eval().unwrap();
    host.migrate(&lua, &grant, "notes".into(), 0.0, f).unwrap();
    lua.globals()
        .set(
            "notes",
            host.get_store(&lua, &grant, "notes".into()).unwrap(),
        )
        .unwrap();
    lua.load("assert(#notes:Keys() == 0)").exec().unwrap();
}

/// A 0.4 home's v1 data: plugin `groups`' `h7.store` file and its meta of
/// chat c1 in `chats.json`, beside another plugin's.
fn home_04() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("plugin-data").join("groups");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("store.json"),
        json!({"version": 0, "data": {"tags/c1": ["work"], "by": "tag"}}).to_string(),
    )
    .unwrap();
    let chats = json!({
        "c1": {"name": "Fix login", "pinned": false, "plugins": {
            "groups": {"tag": "work", "__inherit": ["tag"]},
            "other": {"z": 1},
        }},
        "c2": {"name": "No meta", "pinned": false},
    });
    std::fs::write(home.path().join("chats.json"), chats.to_string()).unwrap();
    home
}

#[test]
fn a_04_homes_v1_data_is_read_where_v1_kept_it() {
    let home = home_04();
    let v1 = HomeV1::new(home.path());
    assert_eq!(
        Json::Object(v1.store("groups")),
        json!({"tags/c1": ["work"], "by": "tag"})
    );
    // Only the plugin's own meta, without the list of inherited keys.
    let meta = v1.chat_meta("groups");
    assert_eq!(meta.len(), 1, "{meta:?}");
    assert_eq!(Json::Object(meta["c1"].clone()), json!({"tag": "work"}));
    // A plugin v1 kept nothing for has nothing.
    assert!(v1.store("models").is_empty());
    assert!(v1.chat_meta("models").is_empty());
    // A store file that cannot be read gives nothing, and stays.
    let file = home.path().join("plugin-data/groups/store.json");
    std::fs::write(&file, "{\"version\": 0, \"data\": [").unwrap();
    assert!(v1.store("groups").is_empty());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"version\": 0, \"data\": ["
    );
}

#[test]
fn a_migration_from_zero_takes_in_a_04_homes_data() {
    let home = home_04();
    let host = StorageService::new(
        Arc::new(Mem::default()),
        Arc::new(HomeV1::new(home.path())),
        Arc::new(FakeTargets::default()),
        Arc::new(Seen::default()),
    );
    host.open("groups", 1 << 20, stores());
    let lua = Lua::new();
    let grant = Grant::new("groups");
    for store in ["notes", "marks"] {
        let keep = lua.load("function(old) return old end").eval().unwrap();
        host.migrate(&lua, &grant, store.into(), 0.0, keep).unwrap();
    }
    let notes = host.get_store(&lua, &grant, "notes".into()).unwrap();
    let marks = host.get_store(&lua, &grant, "marks".into()).unwrap();
    lua.globals().set("notes", notes).unwrap();
    lua.globals().set("marks", marks).unwrap();
    lua.load(
        r#"
        assert(notes:Get("by") == "tag")
        assert(notes:Get("tags/c1")[1] == "work")
        assert(marks:For("c1"):Get("tag") == "work")
        "#,
    )
    .exec()
    .unwrap();
}

#[test]
fn the_disk_file_round_trips() {
    let home = tempfile::tempdir().unwrap();
    let disk = DiskPersist::new(home.path());
    assert!(disk.load("demo").unwrap().is_none());
    assert!(disk.plugins().unwrap().is_empty());
    disk.save("demo", b"{}").unwrap();
    std::fs::create_dir_all(home.path().join("plugin-data").join("v1-only")).unwrap();
    assert_eq!(disk.plugins().unwrap(), ["demo"]);
    disk.save("demo", b"{\"a\":1}").unwrap();
    assert_eq!(disk.load("demo").unwrap().unwrap(), b"{\"a\":1}");
    let path = home
        .path()
        .join("plugin-data")
        .join("demo")
        .join("storage.json");
    assert!(path.is_file());
}

#[test]
fn a_narrowed_store_and_a_watch_follow_their_chat() {
    let vm = vm();
    vm.run(
        r#"
        marks = Storage:GetStore("marks")
        by_session, by_id = marks:For(s), marks:For("c1")
        watch = by_id:Watch("k")
        titles = Storage:GetRecord("titles")
        title = titles:Watch(s)
        by_id:Set("k", "one")
        titles:Set(s, { title = "t" })
        "#,
    );
    vm.move_chat("c1", "chat-long-id");
    vm.run(
        r#"
        s.ChatId = "chat-long-id"
        assert(by_session:Get("k") == "one")
        assert(by_id:Get("k") == "one")
        assert(watch:Get() == "one")
        assert(title:Get().title == "t")
        -- Writes land at the new id, not the old one.
        by_id:Set("k", "two")
        assert(marks:For("chat-long-id"):Get("k") == "two")
        assert(watch:Get() == "two")
        "#,
    );
    let books = vm.host.books();
    let marks = &books["demo"].file.stores["marks"].targets;
    assert!(!marks.contains_key("c1"), "{:?}", marks.keys());
}

#[test]
fn a_move_to_a_longer_id_keeps_the_count_and_removes_cleanly() {
    let vm = vm();
    vm.run(
        r#"
        local marks = Storage:GetStore("marks")
        marks:For("c1"):Set("a", "x")
        marks:For("c1"):Set("b", "y")
        Storage:GetRecord("titles"):Set("c1", { title = "t" })
        "#,
    );
    vm.host.chat_moved("c1", "a-much-longer-chat-id");
    let (bytes, counted) = vm.bytes();
    assert_eq!(bytes, counted);
    vm.run(
        r#"
        local marks = Storage:GetStore("marks"):For("a-much-longer-chat-id")
        marks:Remove("a")
        marks:Remove("b")
        Storage:GetRecord("titles"):Remove("a-much-longer-chat-id")
        assert(Storage:Usage().Bytes == 0, Storage:Usage().Bytes)
        -- The quota still lets writes in.
        assert(Storage:GetStore("seen"):Set("runs", 1))
        "#,
    );
}

#[test]
fn a_move_onto_data_already_there_merges_by_key() {
    let vm = vm();
    vm.run(
        r#"
        local marks = Storage:GetStore("marks")
        marks:For("c1"):Set("k", "old")
        marks:For("c1"):Set("j", "moved")
        marks:For("c55"):Set("k", "new")
        "#,
    );
    vm.host.chat_moved("c1", "c55");
    vm.run(
        r#"
        local marks = Storage:GetStore("marks"):For("c55")
        assert(marks:Get("k") == "new")
        assert(marks:Get("j") == "moved")
        assert(#marks:Keys() == 2)
        "#,
    );
    let (bytes, counted) = vm.bytes();
    assert_eq!(bytes, counted);
}

#[test]
fn a_fork_over_the_quota_copies_what_fits_with_a_notice() {
    let mut stores = stores();
    stores.insert(
        "tags".into(),
        store("thread", 1, atom("string", false), false, true),
    );
    // Each tag at c1 or c9 costs 22 bytes: two at c1 and one copy fit.
    let vm = vm_with(Arc::default(), stores, 70, V1::default());
    vm.run(
        r#"
        local tags = Storage:GetStore("tags"):For("c1")
        assert(tags:Set("a", "x"))
        assert(tags:Set("b", "y"))
        "#,
    );
    vm.host.forked("c1", "c9");
    let notices = vm.notices();
    assert_eq!(
        notices,
        ["demo: h7/store_quota: the fork did not get all of tags"]
    );
    vm.run(
        r#"
        local tags = Storage:GetStore("tags"):For("c9")
        assert(tags:Get("a") == "x" and tags:Get("b") == nil)
        assert(Storage:Usage().Bytes == 66, Storage:Usage().Bytes)
        "#,
    );
}

#[test]
fn reopening_after_a_failed_close_keeps_the_changes() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 1)"#);
    assert!(vm.host.write_due().is_empty());
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 2)"#);
    *vm.mem.full.lock().unwrap() = true;
    assert!(vm.host.close("demo").is_err());
    vm.host.open("demo", 1 << 20, stores());
    vm.run(r#"assert(Storage:GetStore("seen"):Get("runs") == 2)"#);
    *vm.mem.full.lock().unwrap() = false;
    vm.host.close("demo").unwrap();
    assert_eq!(
        vm.mem.json("demo").unwrap()["stores"]["seen"]["targets"][""]["runs"]["d"],
        json!(2)
    );
    // Closed cleanly: a reopen reads the file again.
    vm.host.open("demo", 1 << 20, stores());
    vm.run(r#"assert(Storage:GetStore("seen"):Get("runs") == 2)"#);
}

#[test]
fn two_writes_of_one_plugin_land_in_order() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 1)"#);
    let (entered, wait) = mpsc::channel();
    let (go, hold) = mpsc::channel();
    *vm.mem.hold.lock().unwrap() = Some((entered, hold));
    // The first write takes runs = 1 and stops inside the save.
    let first = {
        let host = Arc::clone(&vm.host);
        std::thread::spawn(move || host.write_due())
    };
    wait.recv().unwrap();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 2)"#);
    let second = {
        let host = Arc::clone(&vm.host);
        std::thread::spawn(move || host.close("demo"))
    };
    // Give the second write time to overtake, were it able to.
    std::thread::sleep(std::time::Duration::from_millis(200));
    go.send(()).unwrap();
    assert!(first.join().unwrap().is_empty());
    second.join().unwrap().unwrap();
    assert_eq!(
        vm.mem.json("demo").unwrap()["stores"]["seen"]["targets"][""]["runs"]["d"],
        json!(2)
    );
}

#[test]
fn a_closed_plugins_thread_stores_follow_moves_and_forks() {
    let vm = vm();
    vm.run(
        r#"
        Storage:GetRecord("titles"):Set(s, { title = "t" })
        Storage:GetStore("marks"):For(s):Set("k", "v")
        Storage:GetStore("seen"):Set("runs", 1)
        "#,
    );
    vm.host.close("demo").unwrap();
    // The file keeps what a closed plugin's moves need.
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(file["quota"], json!(1 << 20));
    assert_eq!(file["stores"]["titles"]["thread"], json!(true));
    assert_eq!(file["stores"]["titles"]["inherit"], json!(true));
    assert_eq!(file["stores"]["marks"]["inherit"], Json::Null);
    assert_eq!(file["stores"]["seen"]["thread"], Json::Null);

    vm.host.chat_moved("c1", "c5");
    vm.host.forked("c5", "c9");
    vm.host.open("demo", 1 << 20, stores());
    vm.run(
        r#"
        local titles, marks = Storage:GetRecord("titles"), Storage:GetStore("marks")
        assert(titles:Get("c1") == nil and marks:For("c1"):Get("k") == nil)
        assert(titles:Get("c5").title == "t" and marks:For("c5"):Get("k") == "v")
        assert(titles:Get("c9").title == "t" and marks:For("c9"):Get("k") == nil)
        assert(Storage:GetStore("seen"):Get("runs") == 1)
        "#,
    );
    let (bytes, counted) = vm.bytes();
    assert_eq!(bytes, counted);
}

#[test]
fn a_file_without_the_declarations_gets_them_on_open() {
    let mem = Arc::new(Mem::default());
    let old =
        json!({"format": 2, "stores": {"marks": {"targets": {"c1": {"k": {"v": 1, "d": "v"}}}}}});
    (mem.files.lock().unwrap()).insert("demo".into(), serde_json::to_vec(&old).unwrap());
    let vm = vm_with(mem, stores(), 1 << 20, V1::default());
    assert!(vm.host.write_due().is_empty());
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(file["stores"]["marks"]["thread"], json!(true));
}

#[test]
fn a_move_or_a_write_while_close_writes_the_file_is_kept() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("marks"):For(s):Set("k", "v")"#);
    let (entered, wait) = mpsc::channel();
    let (go, hold) = mpsc::channel();
    *vm.mem.hold.lock().unwrap() = Some((entered, hold));
    let closing = {
        let host = Arc::clone(&vm.host);
        std::thread::spawn(move || host.close("demo"))
    };
    wait.recv().unwrap();
    // Both land after close took the bytes and before it forgot the book.
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 2)"#);
    let moving = {
        let host = Arc::clone(&vm.host);
        std::thread::spawn(move || host.chat_moved("c1", "c5"))
    };
    std::thread::sleep(std::time::Duration::from_millis(200));
    go.send(()).unwrap();
    closing.join().unwrap().unwrap();
    moving.join().unwrap();
    vm.host.open("demo", 1 << 20, stores());
    vm.run(
        r#"
        assert(Storage:GetStore("seen"):Get("runs") == 2)
        local marks = Storage:GetStore("marks")
        assert(marks:For("c5"):Get("k") == "v" and marks:For("c1"):Get("k") == nil)
        "#,
    );
}

#[test]
fn a_stuck_write_of_one_plugin_does_not_hold_up_another() {
    let vm = vm();
    vm.host.open("other", 1 << 20, stores());
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 1)"#);
    let (entered, wait) = mpsc::channel();
    let (go, hold) = mpsc::channel();
    *vm.mem.hold.lock().unwrap() = Some((entered, hold));
    // demo's write stops inside its save.
    let writing = {
        let host = Arc::clone(&vm.host);
        std::thread::spawn(move || host.write_due())
    };
    wait.recv().unwrap();
    let (done, closed) = mpsc::channel();
    {
        let host = Arc::clone(&vm.host);
        std::thread::spawn(move || done.send(host.close("other")).unwrap());
    }
    let closed = closed.recv_timeout(std::time::Duration::from_secs(5));
    go.send(()).unwrap();
    assert!(writing.join().unwrap().is_empty());
    assert!(matches!(closed, Ok(Ok(()))), "{closed:?}");
}

#[test]
fn a_chain_of_migrations_runs_in_order_and_a_missing_step_turns_the_store_off() {
    let mut stores = stores();
    stores.get_mut("notes").unwrap().version = 2;
    let v1 = || V1 {
        store: Map::from_iter([("runs".to_string(), json!(4))]),
        ..V1::default()
    };
    let vm = vm_with(Arc::default(), stores.clone(), 1 << 20, v1());
    vm.run(
        r#"
        order = {}
        Storage:Migrate("notes", 0, function(old) table.insert(order, 0); return { v1 = old } end)
        Storage:Migrate("notes", 1, function(old)
            table.insert(order, 1)
            old.v2 = old.v1 * 10
            return old
        end)
        local notes = Storage:GetStore("notes")
        assert(notes:Get("runs").v2 == 40)
        assert(table.concat(order, ",") == "0,1")
        -- Kept at version 2: no migration runs again.
        assert(notes:Get("runs").v2 == 40)
        assert(#order == 2)
        "#,
    );
    vm.host.write_due();
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["notes"]["targets"][""]["runs"],
        json!({"v": 2, "d": {"v1": 4, "v2": 40}})
    );

    // No step from 1: the store is off and the v1 value is kept as it was.
    let vm = vm_with(Arc::default(), stores, 1 << 20, v1());
    vm.run(r#"Storage:Migrate("notes", 0, function(old) return { v1 = old } end)"#);
    vm.run(r#"assert(Storage:GetStore("notes"):Get("runs") == nil)"#);
    let notices = vm.notices();
    assert!(
        notices[0].contains("h7/store_off") && notices[0].contains("no migration from version 1"),
        "{notices:?}"
    );
    vm.host.write_due();
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["notes"]["targets"][""]["runs"],
        json!({"v": 0, "d": 4})
    );
}

#[test]
fn a_closed_plugins_move_on_a_full_disk_is_kept_until_written() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("marks"):For(s):Set("k", "v")"#);
    vm.host.close("demo").unwrap();
    *vm.mem.full.lock().unwrap() = true;
    vm.host.chat_moved("c1", "c5");
    let notices = vm.notices();
    assert!(
        notices
            .iter()
            .any(|n| n.contains("demo: its thread stores")),
        "{notices:?}"
    );
    // Still full: the move waits in memory and is tried again.
    assert_eq!(vm.host.write_due().len(), 1);
    *vm.mem.full.lock().unwrap() = false;
    assert!(vm.host.write_due().is_empty());
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["marks"]["targets"]["c5"]["k"]["d"],
        json!("v")
    );
    assert_eq!(file["stores"]["marks"]["targets"]["c1"], Json::Null);
    // Written: the closed plugin's book is gone again.
    assert!(!vm.host.books().contains_key("demo"));

    // Another move on a full disk, and the plugin opens before a write.
    *vm.mem.full.lock().unwrap() = true;
    vm.host.chat_moved("c5", "c6");
    *vm.mem.full.lock().unwrap() = false;
    vm.host.open("demo", 1 << 20, stores());
    vm.run(
        r#"
        local marks = Storage:GetStore("marks")
        assert(marks:For("c6"):Get("k") == "v" and marks:For("c5"):Get("k") == nil)
        "#,
    );
    assert!(vm.host.write_due().is_empty());
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["marks"]["targets"]["c6"]["k"]["d"],
        json!("v")
    );
    // Open again: written now, the book stays.
    assert!(vm.host.books().contains_key("demo"));
}

#[test]
fn a_chat_moved_while_lua_runs_gets_the_migrated_or_updated_value() {
    let first = vm();
    first.run(
        r#"
        Storage:GetStore("marks"):For(s):Set("k", "v")
        Storage:GetRecord("titles"):Set(s, { title = "t" })
        "#,
    );
    assert!(first.host.write_due().is_empty());
    let mut stores = stores();
    stores.get_mut("marks").unwrap().version = 2;
    let vm = first.restart(stores, V1::default());
    // Moves a chat as the hub thread would, while Lua runs.
    let (host, chats) = (Arc::clone(&vm.host), Arc::clone(&vm.chats));
    let move_chat = (vm.lua)
        .create_function(move |_, (from, to): (String, String)| {
            (chats.moved.lock().unwrap()).insert(from.clone(), to.clone());
            host.chat_moved(&from, &to);
            Ok(())
        })
        .unwrap();
    vm.lua.globals().set("move_chat", move_chat).unwrap();
    vm.run(
        r#"
        calls = 0
        Storage:Migrate("marks", 1, function(old)
            calls += 1
            move_chat("c1", "c5")
            return old .. "!"
        end)
        local marks = Storage:GetStore("marks"):For(s)
        assert(marks:Get("k") == "v!")
        -- Kept at the new id: no second migration.
        assert(marks:Get("k") == "v!")
        assert(calls == 1)
        local titles = Storage:GetRecord("titles")
        assert(titles:Update("c5", function(old)
            move_chat("c5", "c7")
            return { title = old.title .. "2" }
        end))
        assert(titles:Get("c7").title == "t2")
        "#,
    );
    {
        let books = vm.host.books();
        let stores = &books["demo"].file.stores;
        let marks = &stores["marks"].targets;
        // The second move took marks on to c7 too.
        assert!(!marks.contains_key("c1"), "{:?}", marks.keys());
        assert_eq!(
            marks["c7"]["k"],
            Entry {
                v: 2,
                d: json!("v!")
            }
        );
        let titles = &stores["titles"].targets;
        assert!(!titles.contains_key("c5"), "{:?}", titles.keys());
    }
    let (bytes, counted) = vm.bytes();
    assert_eq!(bytes, counted);
}

#[test]
fn a_closed_plugins_move_and_fork_wait_while_its_file_cannot_be_read() {
    let vm = vm();
    vm.run(
        r#"
        Storage:GetStore("marks"):For(s):Set("k", "v")
        Storage:GetRecord("titles"):Set(s, { title = "t" })
        "#,
    );
    vm.host.close("demo").unwrap();
    *vm.mem.broken.lock().unwrap() = true;
    vm.host.chat_moved("c1", "c5");
    let notices = vm.notices();
    assert!(
        notices
            .iter()
            .any(|n| n.contains("demo: its storage.json cannot be read")),
        "{notices:?}"
    );
    *vm.mem.broken.lock().unwrap() = false;
    // The next fork does the waiting move first.
    vm.host.forked("c5", "c9");
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(file["stores"]["marks"]["targets"]["c1"], Json::Null);
    assert_eq!(
        file["stores"]["titles"]["targets"]["c9"][""]["d"]["title"],
        json!("t")
    );

    // Unreadable again; the open reads it and does the waiting move.
    *vm.mem.broken.lock().unwrap() = true;
    vm.host.chat_moved("c5", "c6");
    *vm.mem.broken.lock().unwrap() = false;
    vm.host.open("demo", 1 << 20, stores());
    vm.run(
        r#"
        local marks = Storage:GetStore("marks")
        assert(marks:For("c6"):Get("k") == "v" and marks:For("c5"):Get("k") == nil)
        assert(Storage:GetRecord("titles"):Get("c9").title == "t")
        "#,
    );
    let (bytes, counted) = vm.bytes();
    assert_eq!(bytes, counted);
}

#[test]
fn a_failed_close_is_forgotten_once_written() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("seen"):Set("runs", 1)"#);
    *vm.mem.full.lock().unwrap() = true;
    assert!(vm.host.close("demo").is_err());
    *vm.mem.full.lock().unwrap() = false;
    assert!(vm.host.write_due().is_empty());
    assert!(!vm.host.books().contains_key("demo"));
    let err = vm.fails(r#"Storage:GetStore("seen")"#);
    assert!(err.contains("demo has no storage open"), "{err}");
    assert_eq!(
        vm.mem.json("demo").unwrap()["stores"]["seen"]["targets"][""]["runs"]["d"],
        json!(1)
    );
}

#[test]
fn v1_thread_data_lands_at_the_chats_id_now() {
    let v1 = V1 {
        meta: BTreeMap::from([(
            "c1".to_string(),
            Map::from_iter([("title".to_string(), json!("old title"))]),
        )]),
        ..V1::default()
    };
    let vm = vm_with(Arc::default(), stores(), 1 << 20, v1);
    // Moved before the store's first use: nothing in the book moves yet.
    vm.move_chat("c1", "c5");
    vm.run(
        r#"
        Storage:Migrate("titles", 0, function(old) return { title = old.title } end)
        assert(Storage:GetRecord("titles"):Get("c5").title == "old title")
        "#,
    );
    let books = vm.host.books();
    let titles = &books["demo"].file.stores["titles"].targets;
    assert!(!titles.contains_key("c1"), "{:?}", titles.keys());
}

#[test]
fn a_closed_plugins_unreadable_file_is_noticed_once_until_it_is_read() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("marks"):For(s):Set("k", "v")"#);
    vm.host.close("demo").unwrap();
    *vm.mem.broken.lock().unwrap() = true;
    vm.host.chat_moved("c1", "c5");
    vm.host.chat_moved("c5", "c6");
    vm.host.chat_moved("c5", "c6");
    let notices = vm.notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(vm.host.pending()["demo"].changes.len(), 2);
    // Read again: both moves are done, and a new failure is told again.
    *vm.mem.broken.lock().unwrap() = false;
    vm.host.forked("c6", "c7");
    assert!(vm.notices().is_empty());
    assert!(!vm.host.pending().contains_key("demo"));
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["marks"]["targets"]["c6"]["k"]["d"],
        json!("v")
    );
    *vm.mem.broken.lock().unwrap() = true;
    vm.host.chat_moved("c6", "c8");
    assert_eq!(vm.notices().len(), 1);
}

#[test]
fn a_store_no_longer_declared_does_not_count_against_the_quota() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("notes"):Set("big", string.rep("x", 500))"#);
    vm.host.close("demo").unwrap();
    let mut kept = stores();
    kept.remove("notes");
    let vm = vm_with(Arc::clone(&vm.mem), kept, 100, V1::default());
    vm.run(
        r#"
        local ok, err = Storage:GetStore("seen"):Set("b", 1234567890123)
        assert(ok, err and err.message)
        assert(Storage:Usage().Bytes == 30, Storage:Usage().Bytes)
        "#,
    );
    let (bytes, counted) = vm.bytes();
    assert_eq!(bytes, counted);
    // The old data stays in the file.
    vm.host.close("demo").unwrap();
    let file = vm.mem.json("demo").unwrap();
    assert_eq!(
        file["stores"]["notes"]["targets"][""]["big"]["d"],
        json!("x".repeat(500))
    );
}

#[test]
fn a_move_while_an_open_plugins_file_cannot_be_read_is_done_when_it_is_read() {
    let vm = vm();
    vm.run(r#"Storage:GetStore("marks"):For(s):Set("k", "v")"#);
    vm.host.close("demo").unwrap();
    *vm.mem.broken.lock().unwrap() = true;
    vm.host.open("demo", 1 << 20, stores());
    vm.host.chat_moved("c1", "c5");
    vm.host.close("demo").unwrap();
    *vm.mem.broken.lock().unwrap() = false;
    vm.host.open("demo", 1 << 20, stores());
    vm.run(
        r#"
        local marks = Storage:GetStore("marks")
        assert(marks:For("c5"):Get("k") == "v" and marks:For("c1"):Get("k") == nil)
        "#,
    );
}

#[test]
fn a_thread_with_no_chat_yet_reads_empty_and_refuses_writes_until_it_has_one() {
    let vm = vm();
    vm.run(
        r#"
        fresh = { Id = "s9", Folder = "/work/a" }
        local marks = Storage:GetStore("marks"):For(fresh)
        local titles = Storage:GetRecord("titles")
        assert(marks:Get("k") == nil)
        assert(#marks:Keys() == 0)
        local ok, err = marks:Set("k", "one")
        assert(not ok and err.code == "h7/store_no_chat", err and err.code)
        ok, err = marks:Update("k", function() return "one" end)
        assert(not ok and err.code == "h7/store_no_chat")
        marks:Remove("k")
        assert(titles:Get(fresh) == nil)
        ok, err = titles:Set(fresh, { title = "T" })
        assert(not ok and err.code == "h7/store_no_chat")
        ok, err = titles:Update(fresh, function() return { title = "T" } end)
        assert(not ok and err.code == "h7/store_no_chat")
        titles:Remove(fresh)
        watched = marks:Watch("k")
        recorded = titles:Watch(fresh)
        assert(watched:Get() == nil and recorded:Get() == nil)
        -- The agent started: the same narrowed store now has the chat.
        fresh.ChatId = "c1"
        assert(marks:Set("k", "one"))
        assert(titles:Set(fresh, { title = "T" }))
        assert(watched:Get() == "one")
        assert(recorded:Get().title == "T")
        assert(Storage:GetStore("marks"):For("c1"):Get("k") == "one")
        "#,
    );
    // A table that is no thread at all is still a wrong target.
    let err = vm.fails(r#"Storage:GetStore("marks"):For({ Folder = "/work/a" })"#);
    assert!(err.contains("h7/bad_argument"), "{err}");
}
