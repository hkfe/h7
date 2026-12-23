#![allow(clippy::unwrap_used)]

use super::*;

/// The checkout's scenarios.
fn scenarios() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fake-claude/scenarios")
}

fn plugin(parent: &Path, name: &str, manifest_extra: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 2\nname = \"{name}\"\nversion = \"0.1.0\"\n\
             description = \"a test plugin\"\nauthors = [\"test\"]\n[h7]\napi = \"^1\"\n{manifest_extra}"
        ),
    )
    .unwrap();
    fs::write(dir.join("init.luau"), "--!strict\n").unwrap();
    dir
}

#[test]
fn every_scenario_has_lines_to_replay_and_says_what_it_is() {
    let list = scenario_list(&scenarios());
    let names: Vec<&str> = list.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["approval", "long", "subagents", "tools"]);
    assert!(names.contains(&DEFAULT_SCENARIO));
    for (name, about) in &list {
        assert!(!about.is_empty(), "{name} has no about.txt");
        let lines = fs::read_to_string(scenarios().join(name).join("fake-claude.jsonl")).unwrap();
        for line in lines.lines() {
            serde_json::from_str::<serde_json::Value>(line)
                .unwrap_or_else(|e| panic!("{name}: {e}: {line}"));
        }
        let chaos = scenarios().join(name).join("fake-claude.chaos.json");
        if chaos.exists() {
            serde_json::from_str::<serde_json::Value>(&fs::read_to_string(chaos).unwrap()).unwrap();
        }
    }
}

#[test]
fn a_playground_has_its_own_home_with_fake_claude_and_the_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let hello = plugin(temp.path(), "hello", "");
    let fake = temp.path().join("fake \"claude\"");
    let ground = make_playground(temp.path(), &hello, &scenarios(), "long", &fake).unwrap();
    assert!(ground.home.starts_with(resolved(&ground.root).unwrap()));
    assert!(ground.folder.starts_with(&ground.root));
    // Its own Claude config folder, empty: the user's chats stay out.
    assert!(ground.claude.starts_with(&ground.root));
    assert_eq!(fs::read_dir(&ground.claude).unwrap().count(), 0);
    let claude = h7_core::config::get(&ground.home, &["claude"]).unwrap();
    assert_eq!(claude.unwrap().as_str(), fake.to_str());
    assert_eq!(dev_in(&ground.home), Some(vec![hello]));
    for file in SCENARIO_FILES {
        assert_eq!(
            fs::read(ground.folder.join(file)).unwrap(),
            fs::read(scenarios().join("long").join(file)).unwrap()
        );
    }
    // Another one is a new folder.
    let other = make_playground(temp.path(), &ground.folder, &scenarios(), "tools", &fake);
    assert_ne!(other.unwrap().root, ground.root);
}

#[test]
fn an_unknown_scenario_names_the_ones_there_are() {
    let temp = tempfile::tempdir().unwrap();
    let hello = plugin(temp.path(), "hello", "");
    for name in ["nope", "../tools", ""] {
        let e = make_playground(temp.path(), &hello, &scenarios(), name, &hello).unwrap_err();
        assert!(
            e.contains("there are approval, long, subagents, tools"),
            "{e}"
        );
    }
}

#[test]
fn a_dev_plugin_never_holds_manage() {
    let temp = tempfile::tempdir().unwrap();
    let fine = plugin(temp.path(), "fine", "[permissions]\nnotify = \"says hi\"\n");
    assert_eq!(plugin_folder(&fine).unwrap(), resolved(&fine).unwrap());
    for (name, extra) in [
        ("listed", "[permissions]\nmanage = \"manages\"\n"),
        (
            "scoped",
            "[services.plugins]\nscopes = [\"read\", \"manage\"]\n",
        ),
    ] {
        let dir = plugin(temp.path(), name, extra);
        let e = plugin_folder(&dir).unwrap_err();
        assert!(e.contains("can never hold manage"), "{name}: {e}");
    }
    let v1 = temp.path().join("old");
    fs::create_dir_all(&v1).unwrap();
    fs::write(
        v1.join("plugin.toml"),
        "name = \"old\"\npermissions = [\"manage\"]\n",
    )
    .unwrap();
    fs::write(v1.join("init.luau"), "").unwrap();
    assert!(plugin_folder(&v1).is_err());
    // No init.luau: no plugin.
    let e = plugin_folder(temp.path()).unwrap_err();
    assert!(e.contains("no src/init.luau"), "{e}");
}

// `h7 plugin migrate` writes the layout of spec 13.1 (`src/init.luau`):
// dev and play take what it writes, and still refuse `manage` there.
#[test]
fn a_migrated_folder_can_be_a_dev_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("hello");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("init.luau"), "h7.after(1, function() end)\n").unwrap();
    let migrated = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn({
            let dir = dir.clone();
            move || crate::migrate::migrate(&dir, None).map(|_| ())
        })
        .unwrap()
        .join()
        .unwrap();
    migrated.unwrap();
    assert!(dir.join("src/init.luau").is_file());
    assert!(!dir.join("init.luau").exists());
    assert_eq!(plugin_folder(&dir).unwrap(), resolved(&dir).unwrap());
    let mut manifest = fs::read_to_string(dir.join("plugin.toml")).unwrap();
    manifest.push_str("\n[services.plugins]\nscopes = [\"manage\"]\n");
    fs::write(dir.join("plugin.toml"), manifest).unwrap();
    let e = plugin_folder(&dir).unwrap_err();
    assert!(e.contains("can never hold manage"), "{e}");
}

#[test]
fn saving_adding_or_removing_a_file_changes_the_stamps() {
    let temp = tempfile::tempdir().unwrap();
    let hello = plugin(temp.path(), "hello", "");
    let first = stamps(&hello);
    assert_eq!(first.len(), 2);
    fs::create_dir_all(hello.join(".git")).unwrap();
    fs::write(hello.join(".git").join("index"), "x").unwrap();
    assert_eq!(stamps(&hello), first, "hidden folders are not watched");
    fs::write(hello.join(".init.luau.swp"), "x").unwrap();
    fs::write(hello.join("#init.luau#"), "x").unwrap();
    fs::write(hello.join("init.luau~"), "x").unwrap();
    fs::write(hello.join("notes.md"), "x").unwrap();
    assert_eq!(
        stamps(&hello),
        first,
        "only .luau files and plugin.toml are watched"
    );
    fs::create_dir_all(hello.join("ui")).unwrap();
    fs::write(hello.join("ui").join("card.luau"), "").unwrap();
    let added = stamps(&hello);
    assert_eq!(added.len(), 3);
    fs::write(hello.join("init.luau"), "--!strict\nlocal x = 1\n").unwrap();
    assert_ne!(stamps(&hello), added);
}

// `plugin dev --off gone` with a relative path, after the folder was
// deleted: it is made absolute from here, taken out, and a folder that
// is not listed is an error rather than a quiet success.
#[test]
fn off_takes_out_a_deleted_folder_given_relative_and_fails_when_not_listed() {
    let home = tempfile::tempdir().unwrap();
    // Here: a relative path is read from the current folder.
    let here = tempfile::tempdir_in(".").unwrap();
    let hello = plugin(here.path(), "hello", "");
    let hello = resolved(&hello).unwrap();
    assert!(set_dev(home.path(), &hello, true).unwrap());
    fs::remove_dir_all(&hello).unwrap();
    let relative = Path::new(here.path().file_name().unwrap()).join("hello");
    assert!(relative.is_relative());
    let out = take_out(home.path(), &relative).unwrap();
    assert_eq!(h7_core::folder_key(&out), h7_core::folder_key(&hello));
    assert_eq!(dev_in(home.path()), Some(vec![]));
    let again = take_out(home.path(), &relative).unwrap_err();
    assert!(again.contains("nothing was taken out"), "{again}");
}

// A dev folder named in plugins.disabled never loads, so dev must say so
// rather than report it loaded.
#[test]
fn a_dev_plugin_named_in_plugins_disabled_is_turned_off() {
    let home = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let hello = plugin(parent.path(), "hello", "");
    assert!(!turned_off(home.path(), &hello));
    fs::write(
        home.path().join("config.toml"),
        "[plugins]\ndisabled = [\"other\", \"hello.luau\"]\n",
    )
    .unwrap();
    assert!(turned_off(home.path(), &hello));
    fs::write(
        home.path().join("config.toml"),
        "[plugins]\ndisabled = [\"other\"]\n",
    )
    .unwrap();
    assert!(!turned_off(home.path(), &hello));
}
