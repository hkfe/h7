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
    assert!(e.contains("no init.luau"), "{e}");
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
    fs::create_dir_all(hello.join("ui")).unwrap();
    fs::write(hello.join("ui").join("card.luau"), "").unwrap();
    let added = stamps(&hello);
    assert_eq!(added.len(), 3);
    fs::write(hello.join("init.luau"), "--!strict\nlocal x = 1\n").unwrap();
    assert_ne!(stamps(&hello), added);
}
