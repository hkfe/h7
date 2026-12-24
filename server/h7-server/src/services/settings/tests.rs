#![allow(clippy::unwrap_used)]

use std::sync::Mutex;

use super::*;
use crate::services::FakeTargets;

const MANIFEST: &str = r#"
schema = 2
name = "demo"
version = "0.1.0"
description = "Settings test"
authors = ["h7"]

[h7]
api = "^1.0"

[settings.show]
type = "bool"
default = true
title = "Show"

[settings.every]
type = "int"
default = 5
title = "Every"

[settings.ratio]
type = "float"
default = 0.5
title = "Ratio"

[settings.label]
type = "string"
default = "hi"
title = "Label"

[settings.mode]
type = "enum"
values = ["a", "b"]
default = "a"
title = "Mode"

[settings.words]
type = "list"
item = "string"
default = ["x"]
title = "Words"

[settings.limits]
type = "list"
item = "int"
default = [1, 2]
title = "Limits"

[settings.client]
type = "string"
optional = true
title = "Client"

[settings.quiet]
type = "bool"
optional = true
title = "Quiet"

[settings.token]
type = "string"
optional = true
secret = true
title = "Token"
"#;

/// A step run inside the next read, after the file is read.
type Hook = Box<dyn FnOnce(&Files) + Send>;

/// Folder files in memory, found by any spelling of the folder, as on
/// disk. The second field, if set, runs inside the next read, after
/// the file is read. The third gives a folder's repository root, by
/// folder key; any other folder is its own root.
#[derive(Default)]
struct Files(
    Mutex<BTreeMap<String, toml::Table>>,
    Mutex<Option<Hook>>,
    Mutex<BTreeMap<String, PathBuf>>,
);

impl Files {
    fn set(&self, folder: &str, text: &str) {
        let table = toml::from_str(text).unwrap();
        let key = FakeTargets::default().folder_key(Path::new(folder));
        self.0.lock().unwrap().insert(key, table);
    }

    /// `folder` is inside the repository at `root`.
    fn repo(&self, folder: &str, root: &str) {
        let key = FakeTargets::default().folder_key(Path::new(folder));
        self.2.lock().unwrap().insert(key, PathBuf::from(root));
    }
}

impl FolderFiles for Files {
    fn read(&self, folder: &Path) -> Option<toml::Table> {
        let key = FakeTargets::default().folder_key(folder);
        let file = self.0.lock().unwrap().get(&key).cloned();
        let during = self.1.lock().unwrap().take();
        if let Some(during) = during {
            during(self);
        }
        file
    }

    fn root(&self, folder: &Path) -> PathBuf {
        let key = FakeTargets::default().folder_key(folder);
        let root = self.2.lock().unwrap().get(&key).cloned();
        root.unwrap_or_else(|| folder.to_path_buf())
    }
}

struct Vm {
    lua: Lua,
    host: Arc<SettingsService>,
    files: Arc<Files>,
    grant: Grant,
}

impl Vm {
    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn fails(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }
}

fn config(text: &str) -> toml::Table {
    toml::from_str(text).unwrap()
}

/// A VM of plugin `demo`, with `Settings` as `h7:GetService` gives it.
/// `mode` and `words` may be set by a folder.
fn vm(cfg: &str) -> Vm {
    let lua = Lua::new();
    let files = Arc::new(Files::default());
    let host = Arc::new(SettingsService::new(
        files.clone(),
        Arc::new(FakeTargets::default()),
    ));
    let manifest = h7_manifest::parse(MANIFEST, "plugin.toml").unwrap();
    let folder_keys =
        BTreeSet::from(["mode".to_string(), "words".to_string(), "token".to_string()]);
    host.load(manifest, folder_keys, &config(cfg));
    let grant = Grant::new("demo");
    let t = lua.create_table().unwrap();
    macro_rules! method {
        ($name:literal, $f:ident) => {{
            let (h, g) = (Arc::clone(&host), grant.clone());
            let f = lua
                .create_function(move |lua, (_this, key): (Value, String)| h.$f(lua, &g, key))
                .unwrap();
            t.set($name, f).unwrap();
        }};
    }
    method!("Bool", bool);
    method!("MaybeBool", maybe_bool);
    method!("Number", number);
    method!("MaybeNumber", maybe_number);
    method!("String", string);
    method!("MaybeString", maybe_string);
    method!("List", list);
    method!("MaybeList", maybe_list);
    {
        let (h, g) = (Arc::clone(&host), grant.clone());
        let f = lua
            .create_function(move |lua, (_this, folder): (Value, Value)| h.for_(lua, &g, folder))
            .unwrap();
        t.set("For", f).unwrap();
    }
    t.set("Changed", host.changed(&lua, &grant).unwrap())
        .unwrap();
    lua.globals().set("Settings", t).unwrap();
    Vm {
        lua,
        host,
        files,
        grant,
    }
}

#[test]
fn each_getter_reads_its_kind_from_config() {
    let vm = vm(r#"
        [plugins.demo]
        every = 9
        label = "yo"
        limits = [3]
        "#);
    vm.run(
        r#"
        assert(Settings:Bool("show"):Get() == true)
        assert(Settings:Number("every"):Get() == 9)
        assert(Settings:Number("ratio"):Get() == 0.5)
        assert(Settings:String("label"):Get() == "yo")
        assert(Settings:String("mode"):Get() == "a")
        local words = Settings:List("words"):Get()
        assert(#words == 1 and words[1] == "x")
        local limits = Settings:List("limits"):Get()
        assert(limits[1] == "3", "list items come as text")
        assert(Settings:MaybeString("client"):Get() == nil)
        assert(Settings:MaybeBool("quiet"):Get() == nil)
        assert(Settings:MaybeNumber("every"):Get() == 9)
        "#,
    );
}

#[test]
fn a_wrong_getter_or_key_is_refused() {
    let vm = vm("");
    for (code, want) in [
        (
            r#"Settings:String("show")"#,
            "show is a setting of type bool: read it with Bool",
        ),
        (
            r#"Settings:MaybeBool("every")"#,
            "every is a setting of type int: read it with MaybeNumber",
        ),
        (
            r#"Settings:Bool("nope")"#,
            "h7/bad_argument: nope is not a declared setting",
        ),
        (
            r#"Settings:String("client")"#,
            "client is optional with no default: read it with MaybeString",
        ),
        (
            r#"Settings:MaybeString("token")"#,
            "token is a secret: read it with Secrets",
        ),
    ] {
        let err = vm.fails(code);
        assert!(err.contains(want), "{code}: {err}");
    }
}

#[test]
fn an_empty_text_reads_as_unset_with_maybe() {
    let vm = vm(r#"
        [plugins.demo]
        client = ""
        label = ""
        "#);
    vm.run(
        r#"
        assert(Settings:MaybeString("client"):Get() == nil)
        assert(Settings:String("label"):Get() == "")
        assert(Settings:MaybeString("label"):Get() == nil)
        "#,
    );
}

#[test]
fn values_are_live_and_changed_fires_after_the_pump() {
    let vm = vm("");
    vm.run(
        r#"
        every = Settings:Number("every")
        seen = {}
        Settings.Changed:Connect(function(key) table.insert(seen, key) end)
        "#,
    );
    vm.host
        .config_changed(&config("[plugins.demo]\nevery = 7\nshow = true\n"));
    vm.run("assert(every:Get() == 7); assert(#seen == 0)");
    assert!(vm.host.pump(&vm.lua, &vm.grant).is_empty());
    vm.run(r#"assert(#seen == 1 and seen[1] == "every", table.concat(seen, ","))"#);
    // Nothing new: nothing fires.
    vm.host
        .config_changed(&config("[plugins.demo]\nevery = 7\n"));
    vm.host.pump(&vm.lua, &vm.grant);
    vm.run("assert(#seen == 1)");
}

#[test]
fn a_folder_sets_only_its_declared_keys() {
    let vm = vm("[plugins.demo]\nmode = \"a\"\n");
    vm.files.set(
        "/work/a",
        r#"
        [plugins.demo]
        mode = "b"
        every = 99
        token = "leak"
        words = ["f"]
        [plugins.other]
        mode = "b"
        "#,
    );
    vm.files.set("/elsewhere", "[plugins.demo]\nmode = \"b\"\n");
    vm.run(
        r#"
        local view = Settings:For("/work/a")
        assert(view:String("mode"):Get() == "b")
        assert(view:List("words"):Get()[1] == "f")
        assert(view:Number("every"):Get() == 5, "every is not a folder setting")
        assert(Settings:String("mode"):Get() == "a")
        -- A Session stands for its folder.
        assert(Settings:For({ Folder = "/work/a" }):String("mode"):Get() == "b")
        -- Outside the workspace: the plain settings.
        assert(Settings:For("/elsewhere"):String("mode"):Get() == "a")
        "#,
    );
    let err = vm.fails(r#"Settings:For("/work/a"):MaybeString("token")"#);
    assert!(err.contains("token is a secret"), "{err}");
}

#[test]
fn an_unloaded_plugin_reads_nothing() {
    let vm = vm("");
    vm.run(r#"show = Settings:Bool("show")"#);
    vm.host.unload("demo");
    let err = vm.fails("show:Get()");
    assert!(err.contains("demo has no settings loaded"), "{err}");
}

#[test]
fn the_disk_reads_a_folder_file() {
    let dir = tempfile::tempdir().unwrap();
    assert!(DiskFolderFiles.read(dir.path()).is_none());
    std::fs::create_dir(dir.path().join(".h7")).unwrap();
    let file = dir.path().join(".h7").join("config.toml");
    std::fs::write(&file, "[plugins.demo]\nmode = \"b\"\n").unwrap();
    let table = DiskFolderFiles.read(dir.path()).unwrap();
    assert_eq!(table["plugins"]["demo"]["mode"].as_str(), Some("b"));
    std::fs::write(&file, "not = = toml").unwrap();
    assert!(DiskFolderFiles.read(dir.path()).is_none());
}

#[test]
fn a_folder_file_that_changes_fires_changed() {
    let vm = vm("");
    vm.files.set("/work/a", "[plugins.demo]\nmode = \"a\"\n");
    vm.run(
        r#"
        mode = Settings:For("/work/a"):String("mode")
        assert(mode:Get() == "a")
        seen = {}
        Settings.Changed:Connect(function(key) table.insert(seen, key) end)
        "#,
    );
    vm.files
        .set("/work/a", "[plugins.demo]\nmode = \"b\"\nevery = 3\n");
    vm.host.folder_changed(Path::new("/work/a"));
    vm.host.pump(&vm.lua, &vm.grant);
    vm.run(r#"assert(mode:Get() == "b"); assert(#seen == 1 and seen[1] == "mode")"#);
}

#[test]
fn every_spelling_of_a_folder_shares_its_file() {
    let vm = vm("");
    vm.files.set("/work/a", "[plugins.demo]\nwords = [\"f\"]\n");
    vm.run(
        r#"
        plain = Settings:For("/work/a"):List("words")
        assert(plain:Get()[1] == "f")
        other = Settings:For("/WORK/A/"):List("words")
        assert(other:Get()[1] == "f")
        seen = {}
        Settings.Changed:Connect(function(key) table.insert(seen, key) end)
        "#,
    );
    vm.files.set("/work/a", "[plugins.demo]\nwords = [\"g\"]\n");
    vm.host.folder_changed(Path::new("/Work/A/"));
    vm.host.pump(&vm.lua, &vm.grant);
    vm.run(
        r#"
        assert(plain:Get()[1] == "g" and other:Get()[1] == "g")
        assert(#seen == 1 and seen[1] == "words", table.concat(seen, ","))
        "#,
    );
}

#[test]
fn a_change_to_a_folder_not_yet_read_fires_nothing() {
    let vm = vm("");
    vm.run(
        r#"
        seen = {}
        Settings.Changed:Connect(function(key) table.insert(seen, key) end)
        "#,
    );
    vm.files.set("/work/b", "[plugins.demo]\nmode = \"b\"\n");
    vm.host.folder_changed(Path::new("/work/b"));
    vm.host.pump(&vm.lua, &vm.grant);
    vm.run(r#"assert(#seen == 0); assert(Settings:For("/work/b"):String("mode"):Get() == "b")"#);
}

#[test]
fn a_change_while_a_folder_is_first_read_is_not_lost() {
    let vm = vm("");
    vm.files.set("/work/a", "[plugins.demo]\nmode = \"a\"\n");
    // The file changes, and the change is told, between the first read
    // and keeping what it read.
    let host = Arc::clone(&vm.host);
    *vm.files.1.lock().unwrap() = Some(Box::new(move |files: &Files| {
        files.set("/work/a", "[plugins.demo]\nmode = \"b\"\n");
        host.folder_changed(Path::new("/work/a"));
    }));
    vm.run(r#"assert(Settings:For("/work/a"):String("mode"):Get() == "b")"#);
}

#[test]
fn a_polled_folder_file_that_changes_fires_changed() {
    let vm = vm("");
    vm.files.set("/work/a", "[plugins.demo]\nmode = \"a\"\n");
    assert!(!vm.host.poll_folders(), "nothing read yet");
    vm.run(
        r#"
        mode = Settings:For("/work/a"):String("mode")
        assert(mode:Get() == "a")
        seen = {}
        Settings.Changed:Connect(function(key) table.insert(seen, key) end)
        "#,
    );
    assert!(!vm.host.poll_folders(), "the file did not change");
    vm.files.set("/work/a", "[plugins.demo]\nmode = \"b\"\n");
    // No one calls folder_changed: the poll notices the edit.
    assert!(vm.host.poll_folders());
    vm.host.pump(&vm.lua, &vm.grant);
    vm.run(r#"assert(mode:Get() == "b"); assert(#seen == 1 and seen[1] == "mode")"#);
    assert!(!vm.host.poll_folders(), "kept the new file");
}

#[test]
fn a_folder_in_a_repo_reads_the_repo_file() {
    let vm = vm("");
    vm.files.set("/work/a", "[plugins.demo]\nmode = \"b\"\n");
    vm.files
        .set("/work/a/sub", "[plugins.demo]\nmode = \"a\"\n");
    vm.files.repo("/work/a/sub", "/work/a");
    vm.run(
        r#"
        mode = Settings:For("/work/a/sub"):String("mode")
        assert(mode:Get() == "b", mode:Get())
        assert(Settings:For("/work/a"):String("mode"):Get() == "b")
        seen = {}
        Settings.Changed:Connect(function(key) table.insert(seen, key) end)
        "#,
    );
    // An edit to the repo's file reaches the subfolder's view.
    vm.files.set("/work/a", "[plugins.demo]\nmode = \"a\"\n");
    vm.host.folder_changed(Path::new("/work/a/sub"));
    vm.host.pump(&vm.lua, &vm.grant);
    vm.run(r#"assert(mode:Get() == "a"); assert(#seen == 1)"#);
}

#[test]
fn the_disk_finds_a_folders_repository_root() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(DiskFolderFiles.root(&plain), plain);
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let sub = repo.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let key = |p: &Path| crate::services::workspace::key(p);
    assert_eq!(key(&DiskFolderFiles.root(&sub)), key(&repo));
    assert_eq!(key(&DiskFolderFiles.root(&repo)), key(&repo));
}
