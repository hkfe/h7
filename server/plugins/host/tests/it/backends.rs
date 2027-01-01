//! Backends as data (plugin API v3 V2.8): the presets and model lists an
//! installed plugin ships, and what the person agreed to run.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use h7_plugins_host::backends::{self, PRESET_SCOPE, Shipped, Standing, offered, run_hash};
use h7_plugins_host::packages::lockfile;

const KIRO: &str = "[backend]\nid = \"kiro\"\nname = \"Kiro\"\nkind = \"cli\"\nprotocol = \"acp\"\n\n\
                    [install]\nprogram = \"kiro-cli\"\nargs = [\"acp\"]\n";
const MODELS: &str = "[[models]]\nid = \"k1\"\nname = \"K1\"\ncontext = 1000\nmax_output = 100\n";
const WITH_SCOPE: &str = "[services]\nbackends = { version = \"^1\", scopes = [\"preset\"] }\n";
const BASIC: &str = "[services]\nbackends = { version = \"^1\" }\n";

/// The installed plugin `name` under `home`, with `files` and a lock
/// entry that agreed to `presets`.
fn installed(
    home: &Path,
    name: &str,
    services: &str,
    files: &[(&str, &str)],
    presets: &BTreeMap<String, String>,
) -> PathBuf {
    let dir = lockfile::plugins_dir(home).join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 4\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{services}"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "").unwrap();
    for (rel, text) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let mut lock = lockfile::read(home).unwrap();
    let mut entry = lockfile::Entry {
        version: "1.0.0".into(),
        hash: String::new(),
        source: "registry".into(),
        requires: Vec::new(),
        other: Default::default(),
    };
    entry.other.insert("tier".into(), "community".into());
    entry.set_presets(presets);
    lock.plugins.insert(name.into(), entry);
    lockfile::write(home, &lock).unwrap();
    dir
}

fn agreed(id: &str, program: &str, args: &[&str]) -> BTreeMap<String, String> {
    let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
    BTreeMap::from([(id.to_string(), run_hash(program, &args))])
}

#[test]
fn a_plugin_folder_is_read_with_the_contract_parsers() {
    let home = tempfile::tempdir().unwrap();
    let dir = installed(
        home.path(),
        "kiro",
        WITH_SCOPE,
        &[("backends/kiro.toml", KIRO), ("models/kiro.toml", MODELS)],
        &BTreeMap::new(),
    );
    let shipped = Shipped::read(&dir).unwrap();
    assert_eq!(shipped.presets.len(), 1);
    let preset = &shipped.presets[0];
    assert_eq!((preset.id(), preset.program()), ("kiro", "kiro-cli"));
    assert_eq!(preset.args(), ["acp"]);
    assert_eq!(preset.hash, run_hash("kiro-cli", &["acp".to_string()]));
    assert_eq!(shipped.models[0].backend, "kiro");
    assert_eq!(shipped.models[0].list.models[0].id, "k1");
    // A folder with neither ships nothing.
    let empty = tempfile::tempdir().unwrap();
    assert!(Shipped::read(empty.path()).unwrap().is_empty());
}

#[test]
fn the_hash_covers_the_program_and_each_argument() {
    let a = run_hash("kiro-cli", &["acp".into()]);
    assert_eq!(a.len(), 64);
    assert_ne!(a, run_hash("kiro-cli", &["acp".into(), "--yolo".into()]));
    assert_ne!(a, run_hash("/opt/kiro-cli", &["acp".into()]));
    // Where one argument ends is part of it.
    assert_ne!(
        run_hash("p", &["ab".into()]),
        run_hash("p", &["a".into(), "b".into()])
    );
}

#[test]
fn bad_files_are_each_a_problem() {
    let files: Vec<(&str, &[u8])> = vec![
        ("backends/other.toml", KIRO.as_bytes()),
        ("backends/bad.toml", b"[backend]\n".as_slice()),
        ("models/Bad Name.toml", MODELS.as_bytes()),
        ("models/none.toml", b"models = []\n".as_slice()),
        ("src/init.luau", b"".as_slice()),
    ];
    let problems = Shipped::from_files(files).unwrap_err();
    assert_eq!(problems.len(), 4, "{problems:?}");
    assert!(problems[0].starts_with("backends/bad.toml"), "{problems:?}");
    assert!(
        problems[1].contains("named after its id (kiro.toml)"),
        "{problems:?}"
    );
}

#[test]
fn a_preset_runs_only_as_the_person_agreed_to_it() {
    let shipped = Shipped::from_files([("backends/kiro.toml", KIRO.as_bytes())]).unwrap();
    let preset = &shipped.presets[0];
    let scope = BTreeSet::from([PRESET_SCOPE.to_string()]);
    let same = agreed("kiro", "kiro-cli", &["acp"]);
    let other = agreed("kiro", "kiro-cli", &["acp", "--yolo"]);
    assert_eq!(backends::standing(preset, &scope, &same), Standing::Agreed);
    assert_eq!(
        backends::standing(preset, &scope, &other),
        Standing::Changed
    );
    assert_eq!(
        backends::standing(preset, &scope, &BTreeMap::new()),
        Standing::New
    );
    assert_eq!(
        backends::standing(preset, &BTreeSet::new(), &same),
        Standing::NoScope
    );
    assert!(shipped.to_ask(&same).is_empty());
    assert_eq!(shipped.to_ask(&other).len(), 1);
}

#[test]
fn installed_plugins_offer_agreed_presets_and_every_model_list() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    installed(
        home,
        "kiro",
        WITH_SCOPE,
        &[("backends/kiro.toml", KIRO), ("models/kiro.toml", MODELS)],
        &agreed("kiro", "kiro-cli", &["acp"]),
    );
    let moved = KIRO.replace("\"kiro\"", "\"moved\"");
    let bare = KIRO.replace("\"kiro\"", "\"bare\"");
    // Agreed to another program: it waits.
    installed(
        home,
        "moved",
        WITH_SCOPE,
        &[("backends/moved.toml", moved.as_str())],
        &agreed("moved", "/old/kiro-cli", &["acp"]),
    );
    // No scope: it never runs. Its model list needs the backends
    // service, which it does not declare, so the list is left out too.
    installed(
        home,
        "bare",
        "",
        &[
            ("backends/bare.toml", bare.as_str()),
            ("models/acp.toml", MODELS),
        ],
        &agreed("bare", "kiro-cli", &["acp"]),
    );
    // The backends service alone: its model list joins.
    installed(
        home,
        "lists",
        BASIC,
        &[("models/acp.toml", MODELS)],
        &BTreeMap::new(),
    );
    let o = offered(home);
    let ids: Vec<(&str, &str)> = (o.presets.iter())
        .map(|(p, preset)| (p.as_str(), preset.id()))
        .collect();
    assert_eq!(ids, [("kiro", "kiro")]);
    let mut waiting = o.waiting.clone();
    waiting.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        waiting,
        [
            ("bare".to_string(), "bare".to_string(), Standing::NoScope),
            ("moved".to_string(), "moved".to_string(), Standing::Changed),
        ]
    );
    let lists: Vec<(&str, &str)> = (o.models.iter())
        .map(|(p, m)| (p.as_str(), m.backend.as_str()))
        .collect();
    assert_eq!(lists, [("kiro", "kiro"), ("lists", "acp")]);

    // A build's own id wins over a preset's.
    assert!(o.presets_without(&["kiro"]).is_empty());
    assert_eq!(o.presets_without(&["acp"]).len(), 1);

    // The list adds its models to its backend's manifest.
    let mut m = o.presets[0].1.manifest.clone();
    assert_eq!(o.add_models(&mut m), [("kiro", vec!["k1".to_string()])]);
    assert_eq!(m.model("k1").unwrap().context, 1000);
}

#[test]
fn a_folder_the_lock_does_not_name_adds_nothing() {
    let home = tempfile::tempdir().unwrap();
    let dir = lockfile::plugins_dir(home.path()).join("stray");
    std::fs::create_dir_all(dir.join("backends")).unwrap();
    std::fs::write(dir.join("backends").join("kiro.toml"), KIRO).unwrap();
    let o = offered(home.path());
    assert!(o.presets.is_empty() && o.models.is_empty() && o.waiting.is_empty());
}
