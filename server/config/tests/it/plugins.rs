#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use h7_config::{Config, ConfigError, Host, Layer, Source, config_path, place_dev};

const HOST: Host = Host { total_ram_mb: 8192 };

fn none() -> Vec<(OsString, OsString)> {
    Vec::new()
}

#[test]
fn no_plugins_table_means_no_dev_folders() {
    let config = Config::from_layers(&[], HOST).unwrap();
    assert!(config.dev_plugins().is_empty());
}

#[test]
fn dev_folders_come_from_the_file_relative_to_it() {
    let home = tempfile::tempdir().unwrap();
    let abs = home.path().join("abs-plugin");
    let text = format!(
        "[plugins]\ndisabled = [\"saver\"]\ndev = [{:?}, \"mine\"]\n",
        abs.display().to_string()
    );
    std::fs::write(config_path(home.path()), text).unwrap();
    let config = Config::load_with(home.path(), none(), HOST).unwrap();
    assert_eq!(config.dev_plugins(), [abs, home.path().join("mine")]);
    assert_eq!(
        config.origin("plugins.dev"),
        Source::File(config_path(home.path()))
    );
}

#[test]
fn a_later_layer_replaces_the_list() {
    let a = Layer::inline("a", "[plugins]\ndev = [\"/one\", \"/two\"]").unwrap();
    let b = Layer::inline("b", "[plugins]\ndev = [\"/three\"]").unwrap();
    let config = Config::from_layers(&[a.clone(), b], HOST).unwrap();
    assert_eq!(config.dev_plugins(), [PathBuf::from("/three")]);
    assert_eq!(config.origin("plugins.dev"), Source::Inline("b"));
    // A layer without the key keeps the list.
    let c = Layer::inline("c", "[limits]\nmailbox = 10").unwrap();
    let config = Config::from_layers(&[a, c], HOST).unwrap();
    assert_eq!(config.dev_plugins().len(), 2);
}

#[test]
fn dev_that_is_not_a_list_of_paths_names_the_table() {
    let e = Layer::inline("t", "[plugins]\ndev = \"/one\"").unwrap_err();
    assert!(
        matches!(
            &e,
            ConfigError::Shape {
                section: "plugins",
                ..
            }
        ),
        "{e}"
    );
    let layer = Layer::inline("t", "plugins = 3").unwrap();
    let e = Config::from_layers(&[layer], HOST).unwrap_err();
    assert!(
        matches!(
            &e,
            ConfigError::NotATable {
                section: "plugins",
                ..
            }
        ),
        "{e}"
    );
}

#[test]
fn a_tilde_is_the_home_folder() {
    let home = Path::new("/home/me");
    let base = Path::new("/etc/h7");
    assert_eq!(
        place_dev(Path::new("~/code/p"), Some(base), Some(home)),
        home.join("code").join("p")
    );
    assert_eq!(place_dev(Path::new("~"), Some(base), Some(home)), home);
    // No home folder: left as written, not joined to the file's folder.
    assert_eq!(
        place_dev(Path::new("~/p"), Some(base), None),
        PathBuf::from("~/p")
    );
    // `~name` is a folder name, not a home.
    assert_eq!(
        place_dev(Path::new("~x/p"), Some(base), Some(home)),
        base.join("~x/p")
    );
    assert_eq!(
        place_dev(Path::new("p"), None, Some(home)),
        PathBuf::from("p")
    );
}
