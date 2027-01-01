#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Backends as data (plugin API v3 V2.8): a preset an installed plugin
//! ships joins the backend list and the engines, once the person agreed
//! to run it, and its model lists join their backend. No test starts a
//! backend CLI.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use h7_plugins_host::backends::run_hash;
use h7_plugins_host::packages::lockfile;
use h7_server::systems::services::backend_catalog;
use h7_server::systems::threads::engines;
use h7_svc_backends::Catalog;

const KIRO: &str = "[backend]\nid = \"kiro\"\nname = \"Kiro\"\nkind = \"cli\"\nprotocol = \"acp\"\n\n\
                    [install]\nprogram = \"kiro-cli\"\nargs = [\"acp\"]\n";
const MODELS: &str = "[[models]]\nid = \"k1\"\nname = \"K1\"\ncontext = 1000\nmax_output = 100\n";

/// The plugin `kiro`, installed under `home` with its preset and model
/// list; `agreed` is the program the lock says the person agreed to.
fn install_kiro(home: &Path, agreed: &str) {
    let dir = lockfile::plugins_dir(home).join("kiro");
    for (rel, text) in [
        (
            "plugin.toml",
            "schema = 4\nname = \"kiro\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
             [services]\nbackends = { version = \"^1\", scopes = [\"preset\"] }\n",
        ),
        ("src/init.luau", ""),
        ("backends/kiro.toml", KIRO),
        ("models/kiro.toml", MODELS),
    ] {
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
    entry.set_presets(&BTreeMap::from([(
        "kiro".to_string(),
        run_hash(agreed, &["acp".to_string()]),
    )]));
    lock.plugins.insert("kiro".into(), entry);
    lockfile::write(home, &lock).unwrap();
}

fn engine_ids(home: &Path) -> Vec<String> {
    engines(Arc::new(h7_warden::Vault::new()), Some(home))
        .unwrap()
        .iter()
        .map(|e| e.manifest().backend.id.clone())
        .collect()
}

#[test]
fn an_agreed_preset_joins_the_catalog_and_the_engines() {
    let home = tempfile::tempdir().unwrap();
    install_kiro(home.path(), "kiro-cli");
    let list = backend_catalog(home.path()).unwrap().backends();
    let kiro = list.iter().find(|b| b.id == "kiro").unwrap();
    assert_eq!(kiro.source.as_deref(), Some("plugin:kiro"));
    assert_eq!(kiro.name, "Kiro");
    assert_eq!(kiro.models[0].id, "k1", "its plugin's model list joins it");
    assert_eq!(kiro.models[0].source.as_deref(), Some("plugin:kiro"));
    assert!(
        list.iter()
            .filter(|b| b.id != "kiro")
            .all(|b| b.source.as_deref() == Some("builtin"))
    );
    assert_eq!(engine_ids(home.path()).last().unwrap(), "kiro");
}

#[test]
fn a_changed_program_waits_for_the_person() {
    let home = tempfile::tempdir().unwrap();
    install_kiro(home.path(), "/somewhere/else/kiro-cli");
    let list = backend_catalog(home.path()).unwrap().backends();
    assert!(list.iter().all(|b| b.id != "kiro"));
    assert!(!engine_ids(home.path()).contains(&"kiro".to_string()));
}

#[test]
fn a_home_with_no_plugins_lists_the_build_alone() {
    let home = tempfile::tempdir().unwrap();
    let ids: Vec<String> = (backend_catalog(home.path()).unwrap().backends().into_iter())
        .map(|b| b.id)
        .collect();
    assert_eq!(ids, ["claude", "codex", "acp", "gemini", "opencode"]);
    assert_eq!(
        engine_ids(home.path()),
        ["claude", "codex", "acp", "gemini", "opencode"]
    );
}

/// The plugin `lists`, installed under `home` with a model list for each
/// built-in backend.
fn install_lists(home: &Path) {
    let dir = lockfile::plugins_dir(home).join("lists");
    let mut files = vec![
        (
            "plugin.toml".to_string(),
            "schema = 4\nname = \"lists\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
             [services]\nbackends = { version = \"^1\" }\n"
                .to_string(),
        ),
        ("src/init.luau".to_string(), String::new()),
    ];
    for id in BUILT {
        let list = MODELS.replace("k1", &format!("{id}-extra"));
        files.push((format!("models/{id}.toml"), list));
    }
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
    lock.plugins.insert("lists".into(), entry);
    lockfile::write(home, &lock).unwrap();
}

const BUILT: [&str; 5] = ["claude", "codex", "acp", "gemini", "opencode"];

#[test]
fn every_engine_takes_the_model_lists_the_catalog_shows() {
    let home = tempfile::tempdir().unwrap();
    install_lists(home.path());
    let list = backend_catalog(home.path()).unwrap().backends();
    // The providers the catalog service offers are built from these.
    let built = engines(Arc::new(h7_warden::Vault::new()), Some(home.path())).unwrap();
    for id in BUILT {
        let extra = format!("{id}-extra");
        let row = list.iter().find(|b| b.id == id).unwrap();
        let model = row.models.iter().find(|m| m.id == extra);
        assert_eq!(
            model.and_then(|m| m.source.as_deref()),
            Some("plugin:lists"),
            "{id}"
        );
        assert!(
            row.models
                .iter()
                .filter(|m| m.id != extra)
                .all(|m| m.source.as_deref() == Some("builtin")),
            "{id}"
        );
        let engine = built
            .iter()
            .find(|e| e.manifest().backend.id == id)
            .unwrap();
        let manifest = engine.manifest();
        assert_eq!(
            manifest.model(&extra).map(|m| m.context),
            Some(1000),
            "{id}'s engine has the listed model"
        );
        let ids = |ids: Vec<&str>| ids.into_iter().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            ids(row.models.iter().map(|m| m.id.as_str()).collect()),
            ids(manifest.models.iter().map(|m| m.id.as_str()).collect()),
            "{id}: the catalog and the engine list the same models"
        );
    }
}
