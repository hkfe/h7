#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Plugin settings live only in `<home>/plugins/<name>/settings.toml`: a
//! `[plugins.<name>]` table left in `config.toml` moves there once, values
//! kept, and the rest of `config.toml` stays as it was.

use std::path::Path;

use h7_server::plugin_settings::{
    file_of, merge_into, move_out_of_config, moved_comment, valid_plugin,
};

fn read_table(path: &Path) -> toml::Table {
    toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

const CONFIG: &str = "# my H7 settings\n\
[limits]\n\
mailbox = 64\n\
\n\
[plugins.allowed]\n\
weather = [\"http\"]\n\
\n\
[plugins.weather]\n\
city = \"Dublin\"\n\
units = \"metric\"\n\
\n\
[plugins.weather.extra]\n\
deep = true\n\
\n\
# approvals I keep\n\
[approvals]\n\
allow = [\"Bash(cargo fmt)\"]\n\
\n\
[plugins.clock]\n\
format = \"24h\"\n";

#[test]
fn config_plugin_tables_move_to_their_files_once_and_the_rest_stays() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::write(h.join("config.toml"), CONFIG).unwrap();
    std::fs::create_dir_all(h.join("plugins/clock")).unwrap();
    std::fs::write(file_of(h, "clock"), "format = \"12h\"\n").unwrap();

    let mut moved = move_out_of_config(h);
    moved.moved.sort();
    assert_eq!(moved.moved, ["clock", "weather"]);
    assert!(moved.left.is_empty(), "{:?}", moved.left);

    let weather = read_table(&file_of(h, "weather"));
    assert_eq!(weather["city"].as_str(), Some("Dublin"));
    assert_eq!(weather["units"].as_str(), Some("metric"));
    assert_eq!(weather["extra"]["deep"].as_bool(), Some(true));
    // A value settings.toml had already wins.
    assert_eq!(
        read_table(&file_of(h, "clock"))["format"].as_str(),
        Some("12h")
    );

    let text = std::fs::read_to_string(h.join("config.toml")).unwrap();
    assert!(text.contains(&moved_comment("weather")), "{text}");
    assert!(text.contains(&moved_comment("clock")), "{text}");
    assert!(text.contains("# my H7 settings\n"), "{text}");
    assert!(text.contains("# approvals I keep\n[approvals]"), "{text}");
    let config = read_table(&h.join("config.toml"));
    assert_eq!(config["limits"]["mailbox"].as_integer(), Some(64));
    assert_eq!(config["approvals"]["allow"].as_array().unwrap().len(), 1);
    // The 0.5 grants are not settings: they stay.
    assert!(config["plugins"].get("allowed").is_some());
    assert!(config["plugins"].get("weather").is_none());
    assert!(config["plugins"].get("clock").is_none());
    h7_config::Config::load(h).unwrap();

    // Once: a second start finds nothing to move and changes nothing.
    let again = move_out_of_config(h);
    assert!(again.moved.is_empty() && again.left.is_empty());
    assert_eq!(
        std::fs::read_to_string(h.join("config.toml")).unwrap(),
        text
    );
}

#[test]
fn an_inline_plugins_table_is_copied_and_config_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let text = "plugins = { weather = { city = \"Cork\" } }\n";
    std::fs::write(h.join("config.toml"), text).unwrap();
    let moved = move_out_of_config(h);
    assert_eq!(moved.moved, ["weather"]);
    assert_eq!(moved.left.len(), 1, "{:?}", moved.left);
    assert!(!moved.left[0].contains("Cork"));
    assert_eq!(
        read_table(&file_of(h, "weather"))["city"].as_str(),
        Some("Cork")
    );
    assert_eq!(
        std::fs::read_to_string(h.join("config.toml")).unwrap(),
        text
    );
}

#[test]
fn a_settings_file_that_is_not_toml_is_never_overwritten() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::create_dir_all(h.join("plugins/weather")).unwrap();
    std::fs::write(file_of(h, "weather"), "not = = toml").unwrap();
    std::fs::write(
        h.join("config.toml"),
        "[plugins.weather]\ncity = \"Cork\"\n",
    )
    .unwrap();
    let moved = move_out_of_config(h);
    assert!(moved.moved.is_empty());
    assert_eq!(moved.left.len(), 1);
    assert!(!moved.left[0].contains("Cork"));
    assert_eq!(
        std::fs::read_to_string(file_of(h, "weather")).unwrap(),
        "not = = toml"
    );
    assert_eq!(
        std::fs::read_to_string(h.join("config.toml")).unwrap(),
        "[plugins.weather]\ncity = \"Cork\"\n"
    );
}

#[test]
fn a_home_without_plugin_settings_in_config_is_untouched() {
    for text in [None, Some("[limits]\nmailbox = 64\n"), Some("not = = toml")] {
        let home = tempfile::tempdir().unwrap();
        if let Some(t) = text {
            std::fs::write(home.path().join("config.toml"), t).unwrap();
        }
        let moved = move_out_of_config(home.path());
        assert!(moved.moved.is_empty() && moved.left.is_empty());
        assert!(!home.path().join("plugins").exists());
    }
}

#[test]
fn the_dev_folders_stay_in_config() {
    let home = tempfile::tempdir().unwrap();
    let text = "[plugins]\ndev = [\"~/code/p\"]\n";
    std::fs::write(home.path().join("config.toml"), text).unwrap();
    let moved = move_out_of_config(home.path());
    assert!(moved.moved.is_empty() && moved.left.is_empty(), "{moved:?}");
    assert_eq!(
        std::fs::read_to_string(home.path().join("config.toml")).unwrap(),
        text
    );
}

#[test]
fn a_plugin_named_dev_still_moves_and_config_loads() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::write(h.join("config.toml"), "[plugins.dev]\ncity = \"Cork\"\n").unwrap();
    let moved = move_out_of_config(h);
    assert_eq!(moved.moved, ["dev"]);
    assert!(moved.left.is_empty(), "{:?}", moved.left);
    assert_eq!(
        read_table(&file_of(h, "dev"))["city"].as_str(),
        Some("Cork")
    );
    let text = std::fs::read_to_string(h.join("config.toml")).unwrap();
    assert!(!text.contains("Cork"), "{text}");
    h7_config::Config::load(h).unwrap();
}

#[test]
fn merge_refuses_a_name_that_is_not_a_plugin() {
    let home = tempfile::tempdir().unwrap();
    for bad in ["", "../x", "Weather", "con", "a/b"] {
        assert!(!valid_plugin(bad), "{bad}");
        assert!(merge_into(home.path(), bad, &toml::Table::new()).is_err());
    }
    assert!(valid_plugin("weather-2"));
}

#[test]
fn a_moved_plugin_setting_is_listed_by_its_namespaced_id_and_round_trips() {
    use h7_svc_catalog::{PluginSettings, TomlSettings};
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::write(
        h.join("config.toml"),
        "[plugins.dispatch]\nmodel = \"opus\"\n\n[plugins.worktrees]\nmodel = \"haiku\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(h.join("plugins/worktrees")).unwrap();
    std::fs::write(file_of(h, "worktrees"), "model = \"sonnet\"\n").unwrap();

    let mut moved = move_out_of_config(h);
    moved.moved.sort();
    assert_eq!(moved.moved, ["dispatch", "worktrees"]);
    // Only what was written is logged: worktrees kept its own value.
    assert_eq!(moved.ids, ["dispatch/model"]);
    assert!(moved.left.is_empty(), "{:?}", moved.left);

    // The catalog reads it back under the plugin's own key, and a save
    // goes to the same file.
    let files = TomlSettings::new(h.to_path_buf());
    assert_eq!(
        files
            .load("dispatch")
            .unwrap()
            .get("model")
            .map(String::as_str),
        Some("opus")
    );
    files
        .save(
            "dispatch",
            "model",
            "sonnet",
            h7_services_api::pb::catalog::OptionKind::Text,
            false,
        )
        .unwrap();
    assert_eq!(
        read_table(&file_of(h, "dispatch"))["model"].as_str(),
        Some("sonnet")
    );
    assert_eq!(
        files
            .load("worktrees")
            .unwrap()
            .get("model")
            .map(String::as_str),
        Some("sonnet")
    );

    // Once: the next start moves nothing.
    let again = move_out_of_config(h);
    assert!(again.moved.is_empty() && again.ids.is_empty());
    let config = read_table(&h.join("config.toml"));
    assert!(config.get("plugins").is_none(), "{config:?}");
}
