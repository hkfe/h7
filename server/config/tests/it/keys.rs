#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;

use h7_config::{
    Config, ConfigError, Host, Keys, Layer, Source, folder_config_path, folder_unbinds,
};

const HOST: Host = Host { total_ram_mb: 8192 };

fn config(text: &str) -> Result<Config, ConfigError> {
    Config::from_layers(&[Layer::inline("config.toml", text)?], HOST)
}

fn chords(list: &[&str]) -> Vec<String> {
    list.iter().map(|c| (*c).to_string()).collect()
}

#[test]
fn the_documented_keys_example_parses() {
    // docs/guide/config.md, Keys, as written there.
    let c = config(
        r#"
[keys]
leader = "ctrl+g"                   # default: ctrl+space
"agents.threads" = "<leader>t"      # one key or chord
"git.status" = ["ctrl+b", "<leader>g s"]  # several keys
"agents.plan" = []                  # unbind

[aliases]
"r" = "review"
"#,
    )
    .unwrap();
    let mut bind = BTreeMap::new();
    bind.insert("agents.plan".to_string(), Vec::new());
    bind.insert("agents.threads".to_string(), chords(&["<leader>t"]));
    bind.insert("git.status".to_string(), chords(&["ctrl+b", "<leader>g s"]));
    assert_eq!(
        c.keys(),
        &Keys {
            leader: Some("ctrl+g".to_string()),
            bind,
        }
    );
    assert_eq!(c.aliases().get("r").map(String::as_str), Some("review"));
}

#[test]
fn quotes_around_an_id_are_optional_and_a_table_is_its_prefix() {
    let dotted = config("[keys]\nagents.threads = \"<leader>t\"\n").unwrap();
    let table = config("[keys.agents]\nthreads = \"<leader>t\"\n").unwrap();
    let quoted = config("[keys]\n\"agents.threads\" = \"<leader>t\"\n").unwrap();
    assert_eq!(dotted.keys(), quoted.keys());
    assert_eq!(table.keys(), quoted.keys());
}

#[test]
fn a_chord_is_spaced_once_and_listed_once() {
    let c =
        config("[keys]\n\"git.status\" = [\" ctrl+b \", \"<leader>g   s\", \"ctrl+b\"]\n").unwrap();
    assert_eq!(
        c.keys().bind["git.status"],
        chords(&["ctrl+b", "<leader>g s"])
    );
}

#[test]
fn a_later_layer_rebinds_an_id_and_keeps_the_rest() {
    let a = Layer::inline(
        "a",
        "[keys]\nleader = \"ctrl+g\"\n\"x.one\" = \"f1\"\n\"x.two\" = \"f2\"\n",
    )
    .unwrap();
    let b = Layer::inline("b", "[keys]\n\"x.one\" = []\n[aliases]\nr = \"review\"\n").unwrap();
    let c = Config::from_layers(&[a, b], HOST).unwrap();
    assert_eq!(c.keys().leader.as_deref(), Some("ctrl+g"));
    assert_eq!(c.keys().bind["x.one"], Vec::<String>::new());
    assert_eq!(c.keys().bind["x.two"], chords(&["f2"]));
    assert_eq!(c.aliases().len(), 1);
}

#[test]
fn no_keys_table_binds_nothing() {
    let c = config("[limits]\nmailbox = 10\n").unwrap();
    assert_eq!(c.keys(), &Keys::default());
    assert!(c.aliases().is_empty());
}

#[test]
fn malformed_keys_and_aliases_name_the_key() {
    for (text, key) in [
        ("[keys]\n\"x.one\" = 3\n", "keys.x.one"),
        ("[keys]\n\"x.one\" = [\"f1\", 2]\n", "keys.x.one"),
        ("[keys]\n\"x.one\" = \" \"\n", "keys.x.one"),
        ("[keys]\nleader = []\n", "keys.leader"),
        ("[aliases]\nr = 1\n", "aliases.r"),
        ("[aliases]\nr = \"two words\"\n", "aliases.r"),
    ] {
        let e = config(text).unwrap_err();
        assert!(
            matches!(&e, ConfigError::Keys { key: k, .. } if k == key),
            "{text}: {e:?}"
        );
        assert_eq!(e.code(), "h7/config_invalid");
    }
    let e = config("keys = 1\n").unwrap_err();
    assert!(
        matches!(
            e,
            ConfigError::NotATable {
                section: "keys",
                ..
            }
        ),
        "{e:?}"
    );
}

#[test]
fn an_alias_drops_its_slash() {
    let c = config("[aliases]\n\"/r\" = \"/review\"\n").unwrap();
    assert_eq!(c.aliases().get("r").map(String::as_str), Some("review"));
}

#[test]
fn a_folder_file_may_only_unbind() {
    let root = tempfile::tempdir().unwrap();
    // No file unbinds nothing.
    assert_eq!(folder_unbinds(root.path()).unwrap(), Vec::<String>::new());
    let file = folder_config_path(root.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "[git]\ncoauthor = false\n[keys]\n\"agents.plan\" = []\n\"git.status\" = []\n",
    )
    .unwrap();
    assert_eq!(
        folder_unbinds(root.path()).unwrap(),
        ["agents.plan", "git.status"]
    );
    std::fs::write(
        &file,
        "[keys]\n\"agents.plan\" = []\n\"git.status\" = \"ctrl+b\"\n",
    )
    .unwrap();
    let e = folder_unbinds(root.path()).unwrap_err();
    match &e {
        ConfigError::FolderBinds { at, key } => {
            assert_eq!(at, &Source::File(file.clone()));
            assert_eq!(key, "keys.git.status");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(e.code(), "h7/config_invalid");
    std::fs::write(&file, "[keys]\nleader = \"ctrl+g\"\n").unwrap();
    assert!(matches!(
        folder_unbinds(root.path()).unwrap_err(),
        ConfigError::FolderBinds { key, .. } if key == "keys.leader"
    ));
}
